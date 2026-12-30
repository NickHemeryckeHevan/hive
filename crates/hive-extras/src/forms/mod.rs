//! Forms that people make in the panel, and what visitors fill in.

mod design;
mod questions;

use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use hive_admin::{
    Admin, AdminStore, ComesBack, Ctx, Event, Found, Job, ListQuery, Need, Page, Plugin,
    PluginInfo, Route, Screen,
};
use hive_core::{
    HttpError, IntoResponse, Json, Method, OrAbort, Reply, Request, Response, abort, header,
};
use hive_db::{Db, Param, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use design::Design;
use questions::Answer;

const KEY: &str = "form";
const DAY: i64 = 24 * 60 * 60;
/// The question that people don't see. Programs that fill in everything give themselves away.
const TRAP: &str = "company-website";

/// Forms that people make in the panel. The answers come in there as well.
///
/// ```ignore
/// let db = Db::from_env();
/// let admin = Forms::new(db.clone()).panel(Admin::new());
/// App::new().with(db).with(admin)
/// ```
pub struct Forms(Store);

struct Store {
    db: Db,
    made: OnceCell<()>,
    first: Vec<Form>,
}

/// A form, as people make it in the panel.
#[derive(Debug, Clone, Serialize, Deserialize, hive_macros::AdminModel)]
#[admin(name = "Form", icon = "list", group = "Forms")]
#[serde(default)]
pub struct Form {
    #[admin(
        id,
        manual,
        help = "A short name for your site, such as contact. Small letters, numbers and -."
    )]
    pub key: String,
    #[admin(title)]
    pub name: String,
    #[admin(
        long,
        help = "One per line. Say between brackets how to answer: “Email (email)”, \
                “Message (long)”, “Phone (phone, optional)”, “Topic (choice): Order, Other”. \
                There are text, long, email, phone, number, date, choice, several and yes. \
                Without brackets it is one line of text that must be filled in."
    )]
    pub questions: String,
    #[admin(long, optional, help = "What people read after sending it.")]
    pub thanks: String,
    #[admin(
        label = "Keep answers for, in days",
        help = "Older ones are erased by themselves."
    )]
    pub days: i64,
    pub open: bool,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            key: String::new(),
            name: String::new(),
            questions: String::new(),
            thanks: "Thank you! We got your message.".to_string(),
            days: 365,
            open: true,
        }
    }
}

impl Form {
    /// Clean, or why it can't be like this.
    fn checked(mut self) -> Result<Self, HttpError> {
        let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        self.key = self.key.trim().to_string();
        if self.key.is_empty() || self.key.len() > 60 || !self.key.chars().all(fits) {
            return Err(abort(
                400,
                "The key has only a-z, 0-9 and -, such as contact.",
            ));
        }
        if self.name.trim().is_empty() {
            return Err(abort(400, "Give the form a name."));
        }
        if !(1..=3650).contains(&self.days) {
            return Err(abort(400, "Keep answers for 1 to 3650 days."));
        }
        let asked = questions::read(&self.questions).map_err(|why| abort(400, why))?;
        if let Some(question) = asked.iter().find(|question| question.name == TRAP) {
            let text = format!("Call “{}” something else, such as Website.", question.label);
            return Err(abort(400, text));
        }
        Ok(self)
    }
}

/// What someone filled in, as the panel shows it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, hive_macros::AdminModel)]
#[admin(
    name = "Answer",
    icon = "message",
    group = "Forms",
    no_add,
    waiting("status", "new")
)]
#[serde(default)]
struct Entry {
    #[admin(label = "Number")]
    id: i64,
    #[admin(title, readonly)]
    summary: String,
    #[admin(readonly)]
    form: String,
    #[admin(readonly, datetime, label = "Sent (UTC)")]
    sent: String,
    #[admin(choices("new", "done"))]
    status: String,
    #[admin(readonly, long)]
    answers: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Row {
    #[serde(skip_serializing)]
    id: i64,
    form: String,
    sent: i64,
    status: String,
    /// The email addresses in it, each between spaces.
    emails: String,
    answers: String,
}

impl Row {
    fn answers(&self) -> Vec<Answer> {
        serde_json::from_str(&self.answers).unwrap_or_default()
    }

    fn sent(&self) -> String {
        let sent = DateTime::from_timestamp(self.sent, 0).unwrap_or_default();
        sent.format("%Y-%m-%dT%H:%M").to_string()
    }
}

impl From<Row> for Entry {
    fn from(row: Row) -> Self {
        let answers = row.answers();
        let first = answers.first().map(|(_, answer)| answer.as_str());
        let lines = answers.iter().map(|(q, a)| match a.contains('\n') {
            true => format!("{q}:\n{a}"),
            // Not “What is it about?: An order”.
            false if q.ends_with(['?', '.', ':', '!']) => format!("{q} {a}"),
            false => format!("{q}: {a}"),
        });
        Self {
            id: row.id,
            summary: first.unwrap_or_default().chars().take(80).collect(),
            form: row.form.clone(),
            sent: row.sent(),
            answers: lines.collect::<Vec<_>>().join("\n"),
            status: row.status,
        }
    }
}

/// How a form looks, as JSON.
#[derive(Deserialize)]
struct DesignRow {
    form: String,
    design: String,
}

#[derive(Deserialize)]
struct SaveBody {
    key: String,
    design: Design,
}

const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS form_forms (key TEXT PRIMARY KEY, name TEXT NOT NULL, \
     questions TEXT NOT NULL, thanks TEXT NOT NULL, days BIGINT NOT NULL, open BOOLEAN NOT NULL)",
    "CREATE TABLE IF NOT EXISTS form_answers (id {id}, form TEXT NOT NULL, sent BIGINT NOT NULL, \
     status TEXT NOT NULL, emails TEXT NOT NULL, answers TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS form_designs (form TEXT PRIMARY KEY, design TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS form_answers_form ON form_answers (form, sent)",
    "CREATE INDEX IF NOT EXISTS form_answers_status ON form_answers (status, sent)",
];

const ADD_FORM: &str = "INSERT INTO form_forms (key, name, questions, thanks, days, open) \
     VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (key) DO NOTHING";

fn values(form: &Form) -> Vec<Param> {
    params![
        form.key.clone(),
        form.name.clone(),
        form.questions.clone(),
        form.thanks.clone(),
        form.days,
        form.open
    ]
}

fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

fn number(id: &str) -> i64 {
    // Nothing has this id.
    id.parse().unwrap_or(-1)
}

/// Finds this address in `emails`. `_` and `%` mean something in a LIKE.
fn pattern(email: &str) -> String {
    let email = email.trim().to_lowercase();
    let email = email.replace('\\', "\\\\");
    let email = email.replace('%', "\\%").replace('_', "\\_");
    format!("% {email} %")
}

impl Store {
    /// The database, with the tables in it.
    async fn db(&self) -> Result<&Db, HttpError> {
        let id = match self.db.is_postgres() {
            true => "BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
            false => "INTEGER PRIMARY KEY AUTOINCREMENT",
        };
        let make = || async {
            for sql in TABLES {
                let sql = sql.replace("{id}", id);
                // Two servers that start together can both try to make it.
                if let Err(first) = self.db.run(&sql, params![]).await {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    self.db.run(&sql, params![]).await.map_err(|_| first)?;
                }
            }
            let sql = "SELECT COUNT(*) FROM form_forms";
            if !self.first.is_empty() && self.db.value::<i64>(sql, params![]).await? == 0 {
                for form in &self.first {
                    self.db.run(ADD_FORM, values(form)).await?;
                }
            }
            Ok::<_, HttpError>(())
        };
        self.made.get_or_try_init(make).await?;
        Ok(&self.db)
    }

    async fn form(&self, key: &str) -> Result<Option<Form>, HttpError> {
        let sql = "SELECT * FROM form_forms WHERE key = $1";
        Ok(self.db().await?.one(sql, params![key]).await?)
    }

    async fn forms(&self) -> Result<Vec<Form>, HttpError> {
        let sql = "SELECT * FROM form_forms ORDER BY name, key";
        Ok(self.db().await?.all(sql, params![]).await?)
    }

    /// A form that visitors may fill in now.
    async fn open(&self, key: &str) -> Result<Form, HttpError> {
        let form = self.form(key).await?;
        form.filter(|form| form.open)
            .or_abort(404, "This form is closed.")
    }

    /// `None` if nobody designed it.
    async fn design(&self, key: &str) -> Result<Option<Design>, HttpError> {
        let sql = "SELECT form, design FROM form_designs WHERE form = $1";
        let row: Option<DesignRow> = self.db().await?.one(sql, params![key]).await?;
        Ok(row.and_then(|row| serde_json::from_str(&row.design).ok()))
    }

    /// Every form with its questions and its design, for the page where people design them.
    async fn designs(&self) -> Result<Value, HttpError> {
        let forms = self.forms().await?;
        let sql = "SELECT form, design FROM form_designs";
        let designs: Vec<DesignRow> = self.db().await?.all(sql, params![]).await?;
        let forms = forms.into_iter().map(|form| {
            let made = designs.iter().find(|d| d.form == form.key);
            let made = made.and_then(|d| serde_json::from_str::<Design>(&d.design).ok());
            json!({
                "key": form.key,
                "name": form.name,
                "questions": questions::read(&form.questions).unwrap_or_default(),
                "trap": TRAP,
                "design": made.unwrap_or_default(),
            })
        });
        Ok(forms.collect())
    }

    async fn save_design(&self, body: SaveBody) -> Result<(), HttpError> {
        let form = self.form(&body.key).await?.or_404()?;
        let asked = questions::read(&form.questions).map_err(HttpError::internal)?;
        body.design.check(&asked).map_err(|why| abort(400, why))?;
        let sql = "INSERT INTO form_designs (form, design) VALUES ($1, $2) \
                   ON CONFLICT (form) DO UPDATE SET design = excluded.design";
        let design = serde_json::to_string(&body.design)?;
        self.db().await?.run(sql, params![form.key, design]).await?;
        Ok(())
    }

    async fn take(&self, ctx: &Ctx, form: Form, sent: &Value) -> Result<(), HttpError> {
        let asked = questions::read(&form.questions).map_err(HttpError::internal)?;
        // They hear nothing of it, or they would try something else.
        if sent[TRAP].as_str().is_some_and(|text| !text.is_empty()) {
            tracing::info!(
                "form {}: something sent by a program was left out",
                form.key
            );
            return Ok(());
        }
        let taken = questions::take(&asked, sent)?;
        let emails = taken.emails.iter().map(|email| format!(" {email} "));
        let row = Row {
            id: 0,
            form: form.key.clone(),
            sent: now(),
            status: "new".to_string(),
            emails: emails.collect(),
            answers: serde_json::to_string(&taken.answers)?,
        };
        let row: Row = self.db().await?.insert("form_answers", &row).await?;
        // Not what they wrote: other plugins may send this elsewhere.
        let data = json!({ "id": row.id, "form": form.key, "name": form.name });
        ctx.emit("form.sent", &data);
        Ok(())
    }

    async fn erase_old(&self) -> Result<u64, HttpError> {
        let sql = "DELETE FROM form_answers WHERE sent < $1 - $2 * \
                   (SELECT days FROM form_forms WHERE key = form_answers.form)";
        Ok(self.db().await?.run(sql, params![now(), DAY]).await?)
    }
}

impl Forms {
    /// It makes its own tables, `form_forms` and `form_answers`, next to yours.
    pub fn new(db: Db) -> Self {
        Self(Store {
            db,
            made: OnceCell::new(),
            first: Vec::new(),
        })
    }

    /// Begin with these, if there is no form yet.
    ///
    /// # Panics
    /// When one of them has a mistake in it.
    pub fn start_with(mut self, forms: impl IntoIterator<Item = Form>) -> Self {
        let checked = forms.into_iter().map(|form| {
            let key = form.key.clone();
            form.checked()
                .unwrap_or_else(|why| panic!("form `{key}`: {}", why.message))
        });
        self.0.first = checked.collect();
        self
    }

    /// Put the forms in the panel. It is a plugin: people switch it on there.
    pub fn panel(self, admin: Admin) -> Admin {
        let all = Arc::new(self.0);
        admin
            .model::<Form>(Shelf(Arc::clone(&all)))
            .model::<Entry>(Shelf(Arc::clone(&all)))
            .plugin(FormsPlugin(all))
    }
}

/// The forms or the answers.
struct Shelf(Arc<Store>);

impl AdminStore<Form> for Shelf {
    async fn all(&self) -> Result<Vec<Form>, HttpError> {
        self.0.forms().await
    }

    async fn get(&self, id: &str) -> Result<Option<Form>, HttpError> {
        self.0.form(id).await
    }

    async fn create(&self, form: Form) -> Result<(), HttpError> {
        let form = form.checked()?;
        match self.0.db().await?.run(ADD_FORM, values(&form)).await? {
            0 => Err(abort(400, "There is a form with that key already.")),
            _ => Ok(()),
        }
    }

    async fn update(&self, id: &str, form: Form) -> Result<(), HttpError> {
        let form = form.checked()?;
        if form.key != id {
            return Err(abort(400, "The key can't change: your site asks for it."));
        }
        let sql = "UPDATE form_forms SET name = $2, questions = $3, thanks = $4, days = $5, \
                   open = $6 WHERE key = $1";
        match self.0.db().await?.run(sql, values(&form)).await? {
            0 => None.or_404(),
            _ => Ok(()),
        }
    }

    /// Its answers and its design are gone too.
    fn comes_back(&self) -> ComesBack {
        ComesBack::Never
    }

    /// With everything people sent.
    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let tx = self.0.db().await?.begin().await?;
        let sql = "DELETE FROM form_answers WHERE form = $1";
        tx.run(sql, params![id]).await?;
        let sql = "DELETE FROM form_designs WHERE form = $1";
        tx.run(sql, params![id]).await?;
        let sql = "DELETE FROM form_forms WHERE key = $1";
        tx.run(sql, params![id]).await?;
        Ok(tx.commit().await?)
    }
}

impl AdminStore<Entry> for Shelf {
    async fn all(&self) -> Result<Vec<Entry>, HttpError> {
        let sql = "SELECT * FROM form_answers ORDER BY id DESC";
        let rows: Vec<Row> = self.0.db().await?.all(sql, params![]).await?;
        Ok(rows.into_iter().map(Entry::from).collect())
    }

    async fn list(&self, query: &ListQuery) -> Result<Page<Entry>, HttpError> {
        // The columns that are the same in the database.
        let column = |name: &str| {
            ["id", "form", "sent", "status"]
                .iter()
                .find(|c| **c == name)
                .copied()
        };
        let mut values = params![];
        let mut only = Vec::new();
        for (name, value) in &query.filters {
            let Some(column) = column(name).filter(|c| ["form", "status"].contains(c)) else {
                continue;
            };
            values.push(value.clone().into());
            only.push(format!("{column} = ${}", values.len()));
        }
        if let Some(text) = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            let text = text.to_lowercase().replace('\\', "\\\\");
            let text = text.replace('%', "\\%").replace('_', "\\_");
            values.push(format!("%{text}%").into());
            only.push(format!("LOWER(answers) LIKE ${} ESCAPE '\\'", values.len()));
        }
        let only = match only.is_empty() {
            true => String::new(),
            false => format!(" WHERE {}", only.join(" AND ")),
        };
        let sorted = query.sort.as_ref();
        let sorted = sorted.and_then(|(name, down)| Some((column(name)?, *down)));
        let (by, down) = sorted.unwrap_or(("id", true));
        let way = if down { "DESC" } else { "ASC" };
        let db = self.0.db().await?;
        let sql = format!("SELECT COUNT(*) FROM form_answers{only}");
        let total: i64 = db.value(&sql, values.clone()).await?;
        let (many, skip) = (query.per_page, query.offset());
        let sql = format!(
            "SELECT * FROM form_answers{only} ORDER BY {by} {way}, id DESC LIMIT {many} OFFSET {skip}"
        );
        let rows: Vec<Row> = db.all(&sql, values).await?;
        Ok(Page {
            items: rows.into_iter().map(Entry::from).collect(),
            total: total as usize,
        })
    }

    async fn get(&self, id: &str) -> Result<Option<Entry>, HttpError> {
        let sql = "SELECT * FROM form_answers WHERE id = $1";
        let row: Option<Row> = self.0.db().await?.one(sql, params![number(id)]).await?;
        Ok(row.map(Entry::from))
    }

    async fn create(&self, _: Entry) -> Result<(), HttpError> {
        Err(abort(400, "Answers come from the site."))
    }

    async fn update(&self, id: &str, entry: Entry) -> Result<(), HttpError> {
        let sql = "UPDATE form_answers SET status = $2 WHERE id = $1";
        let values = params![number(id), entry.status];
        match self.0.db().await?.run(sql, values).await? {
            0 => None.or_404(),
            _ => Ok(()),
        }
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let sql = "DELETE FROM form_answers WHERE id = $1";
        self.0.db().await?.run(sql, params![number(id)]).await?;
        Ok(())
    }

    async fn waiting(&self) -> Result<Option<usize>, HttpError> {
        let sql = "SELECT COUNT(*) FROM form_answers WHERE status = 'new'";
        let new: i64 = self.0.db().await?.value(sql, params![]).await?;
        Ok(Some(new as usize))
    }
}

struct FormsPlugin(Arc<Store>);

/// What browsers load, on the site and in the panel.
fn file(path: &str) -> Option<Response> {
    let (text, kind) = match path {
        "form.js" => (include_str!("../../web/form.js"), "text/javascript"),
        "form.css" => (include_str!("../../web/form.css"), "text/css"),
        _ => return None,
    };
    let answer = Response::new(text)
        .header(header::CONTENT_TYPE, format!("{kind}; charset=utf-8"))
        .header(header::CACHE_CONTROL, "public, max-age=300");
    Some(answer)
}

impl Plugin for FormsPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo::new(KEY, "Forms")
            .about("Forms that you make yourself, such as a contact form.")
            .group("Site")
            .icon("list")
            .screen("Form design")
    }

    fn needs(&self) -> Vec<Need> {
        vec![Need::ReadsPeople]
    }

    fn routes(&self) -> Vec<Route> {
        vec![
            Route::get("form").per_minute(120),
            Route::post("send").per_minute(10),
            Route::get("form.js").per_minute(300),
            Route::get("form.css").per_minute(300),
        ]
    }

    async fn on_route(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        if let Some(file) = file(path) {
            return Ok(file);
        }
        let query = req.parts.query_string().unwrap_or_default().to_string();
        let mut query = form_urlencoded::parse(query.as_bytes());
        let key = query.find(|(name, _)| name == "key");
        let key = key.map(|(_, key)| key.into_owned()).unwrap_or_default();
        let form = self.0.open(&key).await?;
        let answer = match path {
            "send" => {
                let sent: Value = req.json().await?;
                let thanks = form.thanks.clone();
                self.0.take(ctx, form, &sent).await?;
                json!({ "thanks": thanks })
            }
            _ => {
                let asked = questions::read(&form.questions).map_err(HttpError::internal)?;
                let design = self.0.design(&form.key).await?;
                json!({ "key": form.key, "name": form.name, "questions": asked, "trap": TRAP,
                        "design": design })
            }
        };
        Ok(Json(answer)
            .into_response()
            .header("cache-control", "no-store"))
    }

    fn jobs(&self) -> Vec<Job> {
        let every = Duration::from_secs(60 * 60);
        vec![Job::every(every, "old", "Erase old answers")]
    }

    async fn run_job(&self, _ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        let erased = self.0.erase_old().await?;
        Ok(format!("{erased} old answers erased"))
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        Ok(Screen::new().page("design", "Design your forms"))
    }

    async fn on_panel(&self, _ctx: &Ctx, path: &str, req: Request) -> Reply {
        if let Some(file) = file(path) {
            return Ok(file);
        }
        let post = req.method() == Method::POST;
        let (text, kind) = match path {
            "forms" if !post => return Ok(Json(self.0.designs().await?).into_response()),
            "save" if post => {
                self.0.save_design(req.json().await?).await?;
                return Ok(json!({ "saved": true }).into_response());
            }
            "design" => (
                include_str!("../../web/designer/designer.html"),
                "text/html",
            ),
            "designer.css" => (include_str!("../../web/designer/designer.css"), "text/css"),
            "designer.js" => {
                let script = include_str!("../../web/designer/designer.js");
                (script, "text/javascript")
            }
            _ => return Err(HttpError::not_found("Not Found")),
        };
        Ok(Response::new(text).header(header::CONTENT_TYPE, format!("{kind}; charset=utf-8")))
    }

    fn events(&self) -> Vec<Event> {
        vec![Event::new("form.sent", "Someone filled in a form")]
    }

    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let sql = "SELECT * FROM form_answers WHERE emails LIKE $1 ESCAPE '\\' ORDER BY id";
        let rows: Vec<Row> = self.0.db().await?.all(sql, params![pattern(email)]).await?;
        let found = rows.iter().map(|row| {
            let answers = row.answers().into_iter();
            let answers: serde_json::Map<String, Value> =
                answers.map(|(q, a)| (q, Value::from(a))).collect();
            let data = json!({ "sent": row.sent(), "answers": answers });
            Found::new(format!("Form {}", row.form), data)
        });
        Ok(found.collect())
    }

    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        let sql = "DELETE FROM form_answers WHERE emails LIKE $1 ESCAPE '\\'";
        let gone = self.0.db().await?.run(sql, params![pattern(email)]).await?;
        Ok(gone as usize)
    }
}
