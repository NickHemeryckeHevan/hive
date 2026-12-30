//! A staging site: clients point at what should be different, and the makers see it on a board.

mod store;

use std::time::Duration;

use cookie::{Cookie, SameSite};
use hive_admin::{
    Ctx, Event, Found, Head, Health, Job, Need, Plugin, PluginInfo, Route, Screen, Setting,
    Settings, admin,
};
use hive_core::{
    Html, HttpError, IntoResponse, Json, Method, Redirect, Reply, Request, StatusCode, abort,
    header, request,
};
use hive_db::Db;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::util::{escape, file, now};
use store::{Change, Comment, Guest, STATES, Store};

const KEY: &str = "staging";
const COOKIE: &str = "hive_staging";
/// In the link that people get: `https://staging.example.com/?review=…`.
const ASK: &str = "review";
/// The board shows who worked on what in these days.
const WEEKS: i64 = 14 * 24 * 60 * 60;

/// For the site where a client looks before it goes live. They get a small button on every page: it
/// makes a picture of the page, they mark what they mean and write what should be different. Every
/// comment becomes a ticket on a board in the panel, with who works on it since when.
///
/// ```ignore
/// Admin::new().plugin(Staging::new(db.clone()))
/// ```
///
/// Only people with a link from the panel can comment, and by default only they can see the site. Your
/// own frontend can send a comment too: `POST /_p/staging/comment` with `{ "text": …, "page": … }`.
pub struct Staging(Store);

#[derive(Deserialize)]
struct Answer {
    number: i64,
    good: bool,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct Note {
    id: i64,
    text: String,
    #[serde(default)]
    shown: bool,
}

#[derive(Deserialize)]
struct Invite {
    name: String,
}

#[derive(Deserialize)]
struct Which {
    id: i64,
}

fn fresh(value: Value) -> Reply {
    let answer = Json(value).into_response();
    Ok(answer.header(header::CACHE_CONTROL, "no-store"))
}

impl Staging {
    /// It makes its own tables, `staging_…`, next to yours.
    pub fn new(db: Db) -> Self {
        Self(Store::new(db))
    }

    /// Who asks this: someone of the panel, or someone with a link. A frontend at another address
    /// sends what is in the link as `Authorization: Bearer …`.
    async fn guest(&self) -> Result<Option<Guest>, HttpError> {
        let req = request();
        let bearer = req.header("authorization");
        if let Some(token) = bearer.and_then(|text| text.strip_prefix("Bearer ")) {
            return self.0.guest(token).await;
        }
        if let Some(name) = admin().who().await {
            return Ok(Some(Guest { name, link: 0 }));
        }
        match req.cookie(COOKIE) {
            Some(token) => self.0.guest(token).await,
            None => Ok(None),
        }
    }

    async fn all(&self) -> Result<Value, HttpError> {
        let me = admin().who().await.unwrap_or_default();
        let tickets = self.0.tickets().await?;
        let work = self.0.work(now() - WEEKS).await?;
        let mut people: Vec<&str> = tickets.iter().map(|t| t.who.as_str()).collect();
        people.extend(work.iter().map(|work| work.who.as_str()));
        people.push(&me);
        people.retain(|name| !name.is_empty());
        people.sort_unstable();
        people.dedup();
        let states = STATES.iter();
        let states: Vec<Value> = states
            .map(|(key, name)| json!({ "key": key, "name": name }))
            .collect();
        let shown: Vec<Value> = tickets.iter().map(store::Ticket::for_board).collect();
        Ok(
            json!({ "me": me, "now": now(), "states": states, "people": people,
                   "tickets": shown, "work": work }),
        )
    }
}

/// Always there: what a container platform asks to see whether the app runs, and the button for a
/// frontend at another address. `me` only says who is asking.
const OPEN: &[&str] = &[
    "/health",
    "/health/ready",
    "/_p/staging/button.js",
    "/_p/staging/button.css",
    "/_p/staging/me",
];

impl Plugin for Staging {
    fn info(&self) -> PluginInfo {
        PluginInfo::new(KEY, "Staging")
            .about("Clients comment on the site with a picture, and you see it on a board.")
            .group("Site")
            .icon("list")
            .screen("Comments and board")
            .setting(
                Setting::switch("closed", "Only for people with a link")
                    .default("true")
                    .help("Others don't see the site. People who are logged in to the panel do."),
            )
            .setting(
                Setting::switch("button", "Show the button on every page")
                    .default("true")
                    .help("Off: your own site shows it. See the documentation of hive-extras."),
            )
            .setting(
                Setting::text("site", "Address of the site")
                    .help("Only if it is not where this panel is, such as https://staging.example.com. The links go there."),
            )
            .setting(
                Setting::number("days", "Keep what is done for so many days")
                    .min(1.0)
                    .max(3650.0)
                    .default("90")
                    .required(),
            )
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::ReadsPeople,
            Need::Other(
                "For a site that is not live yet: search engines are told to stay away."
                    .to_string(),
            ),
        ]
    }

    /// So nobody forgets it on the real site.
    fn health(&self, settings: &Settings) -> Health {
        match settings.is_on("closed") {
            true => Health::Warning("Only people with a link can see the site.".to_string()),
            false => Health::Ok,
        }
    }

    fn head(&self, settings: &Settings, head: &mut Head) {
        head.meta("robots", "noindex, nofollow");
        if settings.is_on("button") {
            head.script("/_p/staging/button.js");
        }
    }

    async fn on_request(&self, ctx: &Ctx) -> Result<Option<hive_core::Response>, HttpError> {
        let req = request();
        let asked = req.arg(ASK);
        if let Some(token) = &asked
            && self.0.guest(token).await?.is_some()
        {
            let mut cookie = Cookie::build((COOKIE, token.clone())).path("/");
            // It is only read here.
            cookie = cookie.http_only(true).same_site(SameSite::Lax).permanent();
            req.cookies.add(cookie.build());
            // Without the code, so nobody sends it along with an address.
            let path = match req.path().starts_with("//") {
                true => "/",
                false => req.path(),
            };
            let to = Redirect::to(path).into_response();
            return Ok(Some(to.header(header::CACHE_CONTROL, "no-store")));
        }
        if !ctx.is_on("closed") || OPEN.contains(&req.path()) || self.guest().await?.is_some() {
            return Ok(None);
        }
        let why = match asked {
            Some(_) => "This link doesn't work any more. Ask for a new one.",
            None => "This site isn't open yet. Use the link that you got.",
        };
        if !req.wants_html() {
            return Err(abort(403, why));
        }
        let page = format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Not open yet</title>\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <meta name=\"robots\" content=\"noindex\"></head><body><h1>Not open yet</h1><p>{why}</p>\
             <p><a href=\"{}/\">Log in to the panel</a></p></body></html>",
            escape(admin().url())
        );
        let page = Html(page)
            .into_response()
            .with_status(StatusCode::FORBIDDEN);
        Ok(Some(page.header(header::CACHE_CONTROL, "no-store")))
    }

    fn routes(&self) -> Vec<Route> {
        vec![
            Route::get("button.js").per_minute(300),
            Route::get("button.css").per_minute(300),
            Route::get("me").per_minute(300),
            Route::get("comments").per_minute(120),
            Route::post("comment").per_minute(20),
            Route::post("answer").per_minute(20),
        ]
    }

    async fn on_route(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        match path {
            "button.js" => {
                let script = include_str!("../../web/staging/button.js");
                return Ok(file(script, "text/javascript"));
            }
            "button.css" => {
                let style = include_str!("../../web/staging/button.css");
                return Ok(file(style, "text/css"));
            }
            _ => {}
        }
        let guest = self.guest().await?;
        if path == "me" {
            return fresh(json!({ "name": guest.map(|guest| guest.name) }));
        }
        let guest = guest.ok_or_else(|| abort(401, "Open the link that you got first."))?;
        match path {
            "comments" => {
                let page = request().arg("page").unwrap_or_default();
                let said = self.0.said_on(&page).await?;
                let all = self.0.on_page(&page).await?;
                let all: Vec<Value> = all.iter().map(|t| t.for_guests(&said)).collect();
                fresh(json!({ "comments": all }))
            }
            "comment" => {
                let browser = req.headers().get(header::USER_AGENT);
                let browser = browser.and_then(|text| text.to_str().ok());
                let browser = browser.unwrap_or_default().to_string();
                let mut comment: Comment = req.json().await?;
                comment.place.browser = browser;
                let ticket = self.0.add(&guest, comment).await?;
                // Not what they wrote: other plugins may send this elsewhere.
                let data = json!({ "number": ticket.id, "page": ticket.page });
                ctx.emit("staging.comment", &data);
                fresh(json!({ "number": ticket.id }))
            }
            _ => {
                let answer: Answer = req.json().await?;
                let ticket = self
                    .0
                    .answer(&guest, answer.number, answer.good, &answer.text)
                    .await?;
                let data = json!({ "number": ticket.id, "state": ticket.state });
                ctx.emit("staging.moved", &data);
                fresh(json!({ "state": ticket.state }))
            }
        }
    }

    fn events(&self) -> Vec<Event> {
        vec![
            Event::new("staging.comment", "Someone commented on the staging site"),
            Event::new("staging.moved", "A ticket went to another column"),
        ]
    }

    fn jobs(&self) -> Vec<Job> {
        let every = Duration::from_secs(60 * 60);
        vec![Job::every(every, "old", "Erase what was done long ago")]
    }

    async fn run_job(&self, ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        let days = ctx.number("days").unwrap_or(90.0) as i64;
        let erased = self.0.erase_old(days.max(1)).await?;
        Ok(format!("{erased} old tickets erased"))
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        Ok(Screen::new().page("board", "Comments and who works on them"))
    }

    async fn on_panel(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        let me = admin().who().await.unwrap_or_default();
        let post = req.method() == Method::POST;
        match (path, post) {
            ("board", false) => {
                let page = include_str!("../../web/staging/board.html");
                Ok(file(page, "text/html").header(header::CACHE_CONTROL, "no-store"))
            }
            ("board.js", false) => {
                let script = include_str!("../../web/staging/board.js");
                Ok(file(script, "text/javascript"))
            }
            ("board.css", false) => {
                let style = include_str!("../../web/staging/board.css");
                Ok(file(style, "text/css"))
            }
            ("all", false) => fresh(self.all().await?),
            ("ticket", false) => {
                let id = request().arg("id").and_then(|id| id.parse().ok());
                let id = id.unwrap_or_default();
                let ticket = self.0.ticket(id).await?.for_board();
                let (log, picture) = (self.0.log_of(id).await?, self.0.picture(id).await?);
                fresh(json!({ "ticket": ticket, "log": log, "picture": picture }))
            }
            ("links", false) => {
                let site = ctx.get("site").trim_end_matches('/').to_string();
                fresh(json!({ "links": self.0.links().await?, "site": site }))
            }
            ("change", true) => {
                let change: Change = req.json().await?;
                let moved = change.state.is_some();
                let ticket = self.0.change(&me, change).await?;
                if moved {
                    let data = json!({ "number": ticket.id, "state": ticket.state });
                    ctx.emit("staging.moved", &data);
                }
                fresh(ticket.for_board())
            }
            ("note", true) => {
                let note: Note = req.json().await?;
                self.0.note(note.id, &me, &note.text, note.shown).await?;
                fresh(json!({ "saved": true }))
            }
            ("add", true) => {
                let by = Guest { name: me, link: 0 };
                let ticket = self.0.add(&by, req.json().await?).await?;
                fresh(ticket.for_board())
            }
            ("invite", true) => {
                let invite: Invite = req.json().await?;
                fresh(json!(self.0.invite(&invite.name).await?))
            }
            ("uninvite", true) => {
                self.0.uninvite(req.json::<Which>().await?.id).await?;
                fresh(json!({ "gone": true }))
            }
            ("delete", true) => {
                self.0.delete(req.json::<Which>().await?.id).await?;
                fresh(json!({ "gone": true }))
            }
            _ => Err(HttpError::not_found("Not Found")),
        }
    }

    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let all = self.0.about(email).await?;
        let found = all.iter().map(|ticket| {
            let data = json!({ "by": ticket.sender, "page": ticket.page, "text": ticket.text });
            Found::new(format!("Comment {} on the staging site", ticket.id), data)
        });
        Ok(found.collect())
    }

    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        let all = self.0.about(email).await?;
        for ticket in &all {
            self.0.delete(ticket.id).await?;
        }
        Ok(all.len())
    }
}
