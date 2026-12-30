use std::fmt::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hive_core::{
    Form, FromRequest, Html, HttpError, IntoResponse, Method, Reply, Request, StatusCode, request,
};
use serde::Deserialize;
use serde_json::Value;

use crate::journal::{Change, Did, Journal, as_found};
use crate::model::text_of;
use crate::plugin::{Ctx, Found, Job, Need, Plugin, PluginInfo, Screen, Setting, Settings, escape};
use crate::time;

/// Changes on one page.
const SHOWN: usize = 100;
/// Letters of a value in the list.
const SHORT: usize = 60;

/// Undo what people add, change and delete in the panel: a button right after it, and later in a
/// list with who did what.
///
/// It keeps copies of the items in `data/admin-history.json`, which only the app can read, for 30
/// days unless people choose something else. Also of hidden fields, as an item can't come back
/// without them; fields that serde skips stay empty. Changes that the site itself makes are not in it.
pub struct Undo {
    pub(crate) journal: Arc<Journal>,
}

impl Default for Undo {
    fn default() -> Self {
        Self::new()
    }
}

impl Undo {
    pub fn new() -> Self {
        Self::at("data/admin-history.json")
    }

    /// Keep the copies in this file.
    pub fn at(file: impl Into<PathBuf>) -> Self {
        Self {
            journal: Arc::new(Journal::new(file.into())),
        }
    }
}

/// How long changes are kept.
pub(crate) fn days(settings: &Settings) -> u64 {
    settings.number("days").map_or(30, |days| days as u64)
}

#[derive(Deserialize)]
struct Which {
    id: String,
}

impl Plugin for Undo {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("undo", "Undo")
            .about("Undo what someone added, changed or deleted here, and see who did what.")
            .group("Panel")
            .icon("back")
            .setting(
                Setting::number("days", "Keep changes for, in days")
                    .min(1.0)
                    .max(365.0)
                    .default("30")
                    .required(),
            )
            .screen("History")
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::ReadsPeople,
            Need::Other("Keeps a copy of what was changed or deleted.".to_string()),
        ]
    }

    fn jobs(&self) -> Vec<Job> {
        let day = Duration::from_secs(86_400);
        vec![Job::every(day, "forget", "Forget old changes")]
    }

    async fn run_job(&self, settings: &Ctx, _key: &str) -> Result<String, HttpError> {
        Ok(match self.journal.forget(days(settings)).await? {
            0 => "Nothing is too old.".to_string(),
            1 => "Forgot 1 change.".to_string(),
            many => format!("Forgot {many} changes."),
        })
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        Ok(Screen::new().page("history", "What people did"))
    }

    async fn on_panel(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        if path != "history" {
            return Err(HttpError::not_found("Not Found"));
        }
        let search = request().arg("q").unwrap_or_default();
        if req.method() != Method::POST {
            return self.page(ctx, &search, None).await;
        }
        let Which { id } = Form::from_request(req).await?.0;
        let who = ctx.admin.who().await.unwrap_or_default();
        let said = match ctx.admin.panel.undo(&who, &id).await {
            Ok((notice, _)) => Ok(notice.notice),
            Err(err) if err.status.is_client_error() => Err(err.message),
            Err(err) => return Err(err),
        };
        self.page(ctx, &search, Some(said)).await
    }

    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let found = self.journal.about(email).await?;
        let found = found
            .iter()
            .map(|change| Found::new("A change", as_found(change)));
        Ok(found.collect())
    }

    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        self.journal.forget_person(email).await
    }
}

impl Undo {
    /// Plain HTML with forms, so it works in every front, and without JavaScript.
    async fn page(&self, ctx: &Ctx, search: &str, said: Option<Result<String, String>>) -> Reply {
        let changes = self.journal.last(search.trim(), SHOWN).await?;
        let mut html = String::from(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <title>History</title><link rel=\"stylesheet\" href=\"../panel.css\"></head>\
             <body class=\"hive-admin\">",
        );
        let status = match &said {
            Some(Err(_)) => StatusCode::CONFLICT,
            _ => StatusCode::OK,
        };
        let _ = match &said {
            Some(Ok(done)) => write!(
                html,
                "<p class=\"notice\" role=\"status\">{}</p>",
                escape(done)
            ),
            Some(Err(why)) => write!(
                html,
                "<p class=\"problem\" role=\"alert\">{}</p>",
                escape(why)
            ),
            None => Ok(()),
        };
        let _ = write!(
            html,
            "<div class=\"tools\"><form class=\"search\" role=\"search\" action=\"history\">\
             <input type=\"search\" name=\"q\" value=\"{}\" aria-label=\"Search\" \
             placeholder=\"A name, a list or a person\"><button>Search</button></form></div>",
            escape(search)
        );
        if changes.is_empty() {
            let empty = match search.trim() {
                "" => "Nothing was changed since this is on.",
                _ => "Nothing found.",
            };
            let _ = write!(html, "<p class=\"empty\">{empty}</p>");
        } else {
            html.push_str(
                "<div class=\"table\"><table><thead><tr><th>What</th><th>Who</th><th>When</th>\
                 <th><span class=\"sr\">Undo</span></th></tr></thead><tbody>",
            );
            for change in &changes {
                row(&mut html, ctx, change, search);
            }
            html.push_str("</tbody></table></div>");
            if changes.len() == SHOWN {
                let _ = write!(
                    html,
                    "<p class=\"note\">The last {SHOWN}. Search for older ones.</p>"
                );
            }
        }
        html.push_str("</body></html>");
        Ok(Html(html).into_response().with_status(status))
    }
}

fn row(html: &mut String, ctx: &Ctx, change: &Change, search: &str) {
    let mut models = ctx.admin.panel.models.iter();
    let model = models.find(|m| m.slug == change.model);
    let name = match (model, change.items.len()) {
        (Some(model), 1) => model.meta.name.clone(),
        (Some(model), many) => format!("{many} {}", model.meta.plural.to_lowercase()),
        (None, _) => change.model.clone(),
    };
    let did = match change.did {
        Did::Added => "added",
        Did::Changed => "changed",
        Did::Deleted => "deleted",
    };
    let titles: Vec<&str> = change.items.iter().map(|c| c.title.as_str()).collect();
    let titles = short(&titles.join(", "), 4 * SHORT);
    let _ = write!(
        html,
        "<tr><td>{} {did}: <b>{}</b>",
        escape(&name),
        escape(&titles)
    );
    if let (Some(model), Did::Changed) = (model, change.did) {
        for (field, old, new) in change
            .items
            .iter()
            .flat_map(|copy| copy.changed(&model.meta))
        {
            let _ = write!(
                html,
                "<br><span class=\"note\">{}: {} → {}</span>",
                escape(&field.label),
                escape(&shown(old)),
                escape(&shown(new))
            );
        }
    }
    let _ = write!(
        html,
        "</td><td>{}</td><td>{}</td><td>",
        escape(&change.who),
        time::show(change.at)
    );
    if let Some(who) = &change.undone {
        let _ = write!(
            html,
            "<span class=\"note\">Undone by {}</span>",
            escape(who)
        );
    } else if model.is_some_and(|m| !m.meta.readonly) && change.can_undo() {
        let action = crate::panel::query(&[("q", search)]);
        let _ = write!(
            html,
            "<form method=\"post\" action=\"history?{}\"><button name=\"id\" value=\"{}\" \
             aria-label=\"Undo: {} {did}, {}\">Undo</button></form>",
            escape(&action),
            escape(&change.id),
            escape(&name),
            escape(&titles)
        );
    }
    html.push_str("</td></tr>");
}

fn shown(value: &Value) -> String {
    match value {
        Value::Bool(yes) => if *yes { "Yes" } else { "No" }.to_string(),
        value => match text_of(value).trim() {
            "" => "empty".to_string(),
            text => short(text, SHORT),
        },
    }
}

fn short(text: &str, most: usize) -> String {
    match text.chars().count() > most {
        true => text.chars().take(most).collect::<String>() + "…",
        false => text.to_string(),
    }
}
