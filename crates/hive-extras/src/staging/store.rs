//! The tickets, who works on them and who may comment, in the database.

use std::time::Duration;

use hive_core::{HttpError, OrAbort, abort};
use hive_db::{Db, Tx, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::util::now;

const DAY: i64 = 24 * 60 * 60;
/// So much one link can send in a day.
const MOST_A_DAY: i64 = 200;
const LONGEST: usize = 5_000;
const LARGEST: usize = 8_000_000;

/// The columns of the board. A ticket that won't be done is `no`.
pub const STATES: &[(&str, &str)] = &[
    ("new", "To do"),
    ("doing", "Doing"),
    ("check", "To check"),
    ("done", "Done"),
    ("no", "Won't do"),
];
const PRIORITIES: &[&str] = &["high", "normal", "low"];

const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS staging_links (id {id}, name TEXT NOT NULL, \
     token TEXT NOT NULL UNIQUE, made BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS staging_tickets (id {id}, text TEXT NOT NULL, page TEXT NOT NULL, \
     place TEXT NOT NULL, sender TEXT NOT NULL, link BIGINT NOT NULL, state TEXT NOT NULL, \
     priority TEXT NOT NULL, who TEXT NOT NULL, due TEXT NOT NULL, made BIGINT NOT NULL, \
     since BIGINT NOT NULL, has_picture BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS staging_tickets_page ON staging_tickets (page)",
    "CREATE TABLE IF NOT EXISTS staging_pictures (ticket BIGINT PRIMARY KEY, picture TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS staging_log (id {id}, ticket BIGINT NOT NULL, at BIGINT NOT NULL, \
     who TEXT NOT NULL, what TEXT NOT NULL, text TEXT NOT NULL, shown BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS staging_log_ticket ON staging_log (ticket)",
    // From when until when someone worked on something. `ended` is 0 as long as they do.
    "CREATE TABLE IF NOT EXISTS staging_work (id {id}, ticket BIGINT NOT NULL, who TEXT NOT NULL, \
     began BIGINT NOT NULL, ended BIGINT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS staging_work_ticket ON staging_work (ticket)",
];

pub struct Store {
    pub db: Db,
    made: OnceCell<()>,
}

/// Someone who may comment.
#[derive(Debug, Clone, PartialEq)]
pub struct Guest {
    pub name: String,
    /// 0 for people of the panel.
    pub link: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Link {
    pub id: i64,
    pub name: String,
    pub token: String,
    pub made: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ticket {
    /// The database gives it.
    #[serde(skip_serializing)]
    pub id: i64,
    pub text: String,
    pub page: String,
    /// A [`Place`] as JSON.
    pub place: String,
    pub sender: String,
    pub link: i64,
    pub state: String,
    pub priority: String,
    pub who: String,
    pub due: String,
    pub made: i64,
    /// When it came in this state.
    pub since: i64,
    pub has_picture: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Line {
    pub ticket: i64,
    pub at: i64,
    pub who: String,
    pub what: String,
    pub text: String,
    /// Whether the people who comment see it too.
    pub shown: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Work {
    pub ticket: i64,
    pub who: String,
    pub began: i64,
    pub ended: i64,
}

/// What someone sends from the site.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Comment {
    pub text: String,
    /// The path of the page.
    pub page: String,
    /// `data:image/png;base64,…`, also JPEG or WebP.
    pub picture: Option<String>,
    #[serde(flatten)]
    pub place: Place,
}

/// Where on the page it is about, and on what kind of screen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Place {
    /// What comes after the `?` in the address.
    pub query: String,
    /// What they marked in the picture.
    pub area: Option<Area>,
    /// The element that is there, as a CSS selector.
    pub element: String,
    pub width: u32,
    pub height: u32,
    pub browser: String,
}

/// Parts of the width and height of the picture: 0 is the left or the top, 1 the right or the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Area {
    fn inside(self) -> Self {
        let part = |n: f64| {
            if n.is_finite() {
                n.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        let (x, y) = (part(self.x), part(self.y));
        let (w, h) = (part(self.w).min(1.0 - x), part(self.h).min(1.0 - y));
        Self { x, y, w, h }
    }
}

/// What changes on a ticket. What is left out stays as it is.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    pub id: i64,
    pub state: Option<String>,
    pub who: Option<String>,
    pub priority: Option<String>,
    pub due: Option<String>,
    pub text: Option<String>,
}

fn cut(text: &str, most: usize) -> String {
    text.trim().chars().take(most).collect()
}

fn words(text: &str) -> Result<String, HttpError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(abort(400, "Write what it is about."));
    }
    match text.chars().count() > LONGEST {
        true => Err(abort(400, "That is too long. Send it in two parts.")),
        false => Ok(text.to_string()),
    }
}

fn is_picture(url: &str) -> bool {
    let start = ["png", "jpeg", "webp"];
    let mut starts = start
        .iter()
        .map(|kind| format!("data:image/{kind};base64,"));
    let data = starts.find_map(|start| url.strip_prefix(start.as_str()));
    let fits = |c: u8| c.is_ascii_alphanumeric() || b"+/=".contains(&c);
    data.is_some_and(|data| !data.is_empty() && data.bytes().all(fits))
}

/// `2026-12-29`, or nothing.
fn is_day(text: &str) -> bool {
    text.is_empty() || chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

fn state_name(key: &str) -> Option<&'static str> {
    let known = STATES.iter().find(|(known, _)| *known == key);
    known.map(|(_, name)| *name)
}

impl Ticket {
    fn is_busy(&self) -> bool {
        self.state == "doing" && !self.who.is_empty()
    }
}

async fn log(
    tx: &Tx,
    ticket: i64,
    who: &str,
    what: &str,
    text: &str,
    shown: bool,
) -> Result<(), HttpError> {
    let sql = "INSERT INTO staging_log (ticket, at, who, what, text, shown) \
               VALUES ($1, $2, $3, $4, $5, $6)";
    let values = params![ticket, now(), who, what, text, i64::from(shown)];
    tx.run(sql, values).await?;
    Ok(())
}

impl Store {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            made: OnceCell::new(),
        }
    }

    pub async fn db(&self) -> Result<&Db, HttpError> {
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
            Ok::<_, HttpError>(())
        };
        self.made.get_or_try_init(make).await?;
        Ok(&self.db)
    }

    // --- who may comment ---

    pub async fn links(&self) -> Result<Vec<Link>, HttpError> {
        let sql = "SELECT * FROM staging_links ORDER BY name, id";
        Ok(self.db().await?.all(sql, params![]).await?)
    }

    pub async fn invite(&self, name: &str) -> Result<Link, HttpError> {
        let name = cut(name, 80);
        if name.is_empty() {
            return Err(abort(400, "Write who it is for."));
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        let link = json!({ "name": name, "token": token, "made": now() });
        Ok(self.db().await?.insert("staging_links", &link).await?)
    }

    /// Their comments stay.
    pub async fn uninvite(&self, id: i64) -> Result<(), HttpError> {
        let sql = "DELETE FROM staging_links WHERE id = $1";
        self.db().await?.run(sql, params![id]).await?;
        Ok(())
    }

    pub async fn guest(&self, token: &str) -> Result<Option<Guest>, HttpError> {
        if token.len() != 32 {
            return Ok(None);
        }
        let sql = "SELECT * FROM staging_links WHERE token = $1";
        let link: Option<Link> = self.db().await?.one(sql, params![token]).await?;
        Ok(link.map(|link| Guest {
            name: link.name,
            link: link.id,
        }))
    }

    // --- tickets ---

    pub async fn ticket(&self, id: i64) -> Result<Ticket, HttpError> {
        let sql = "SELECT * FROM staging_tickets WHERE id = $1";
        let ticket: Option<Ticket> = self.db().await?.one(sql, params![id]).await?;
        ticket.or_404()
    }

    pub async fn tickets(&self) -> Result<Vec<Ticket>, HttpError> {
        let sql = "SELECT * FROM staging_tickets ORDER BY id";
        Ok(self.db().await?.all(sql, params![]).await?)
    }

    pub async fn on_page(&self, page: &str) -> Result<Vec<Ticket>, HttpError> {
        let sql = "SELECT * FROM staging_tickets WHERE page = $1 ORDER BY id DESC LIMIT 100";
        Ok(self.db().await?.all(sql, params![page]).await?)
    }

    pub async fn add(&self, by: &Guest, comment: Comment) -> Result<Ticket, HttpError> {
        let text = words(&comment.text)?;
        let page = comment.page.trim();
        if !page.is_empty() && !page.starts_with('/') {
            return Err(abort(
                400,
                "`page` is a path of this site, such as /contact.",
            ));
        }
        if let Some(picture) = &comment.picture {
            if picture.len() > LARGEST {
                return Err(abort(413, "That picture is too large."));
            }
            if !is_picture(picture) {
                let why =
                    "`picture` starts with data:image/png;base64, or the same for jpeg or webp.";
                return Err(abort(400, why));
            }
        }
        let db = self.db().await?;
        if by.link != 0 {
            let sql = "SELECT COUNT(*) FROM staging_tickets WHERE link = $1 AND made > $2";
            let sent: i64 = db.value(sql, params![by.link, now() - DAY]).await?;
            if sent >= MOST_A_DAY {
                return Err(abort(429, "That is a lot for one day. Go on tomorrow."));
            }
        }
        let place = Place {
            query: cut(&comment.place.query, 500),
            area: comment.place.area.map(Area::inside),
            element: cut(&comment.place.element, 300),
            browser: cut(&comment.place.browser, 300),
            ..comment.place
        };
        let ticket = Ticket {
            id: 0,
            text,
            page: cut(page, 500),
            place: serde_json::to_string(&place)?,
            sender: by.name.clone(),
            link: by.link,
            state: "new".to_string(),
            priority: "normal".to_string(),
            who: String::new(),
            due: String::new(),
            made: now(),
            since: now(),
            has_picture: i64::from(comment.picture.is_some()),
        };
        let tx = db.begin().await?;
        let ticket: Ticket = tx.insert("staging_tickets", &ticket).await?;
        if let Some(picture) = comment.picture {
            let sql = "INSERT INTO staging_pictures (ticket, picture) VALUES ($1, $2)";
            tx.run(sql, params![ticket.id, picture]).await?;
        }
        log(&tx, ticket.id, &by.name, "made", "", true).await?;
        tx.commit().await?;
        Ok(ticket)
    }

    pub async fn picture(&self, ticket: i64) -> Result<Option<String>, HttpError> {
        #[derive(Deserialize)]
        struct Row {
            picture: String,
        }
        let sql = "SELECT picture FROM staging_pictures WHERE ticket = $1";
        let row: Option<Row> = self.db().await?.one(sql, params![ticket]).await?;
        Ok(row.map(|row| row.picture))
    }

    pub async fn log_of(&self, ticket: i64) -> Result<Vec<Line>, HttpError> {
        let sql = "SELECT ticket, at, who, what, text, shown FROM staging_log \
                   WHERE ticket = $1 ORDER BY id";
        Ok(self.db().await?.all(sql, params![ticket]).await?)
    }

    /// What was said about the tickets of this page, for the people who comment.
    pub async fn said_on(&self, page: &str) -> Result<Vec<Line>, HttpError> {
        let sql = "SELECT l.ticket, l.at, l.who, l.what, l.text, l.shown FROM staging_log l \
                   JOIN staging_tickets t ON t.id = l.ticket \
                   WHERE t.page = $1 AND l.shown = 1 AND l.what = 'note' ORDER BY l.id";
        Ok(self.db().await?.all(sql, params![page]).await?)
    }

    /// Change a ticket, and keep who did what and who works on it since when.
    pub async fn change(&self, by: &str, change: Change) -> Result<Ticket, HttpError> {
        let tx = self.db().await?.begin().await?;
        // Postgres keeps others away from this ticket until we are done. SQLite has one writer.
        let lock = if self.db.is_postgres() {
            " FOR UPDATE"
        } else {
            ""
        };
        let sql = format!("SELECT * FROM staging_tickets WHERE id = $1{lock}");
        let old: Option<Ticket> = tx.one(&sql, params![change.id]).await?;
        let old = old.or_404()?;
        let mut new = old.clone();
        if let Some(text) = &change.text {
            new.text = words(text)?;
        }
        if let Some(priority) = change.priority {
            if !PRIORITIES.contains(&priority.as_str()) {
                return Err(abort(400, "The priority is high, normal or low."));
            }
            new.priority = priority;
        }
        if let Some(due) = change.due {
            if !is_day(&due) {
                return Err(abort(400, "Write the day as 2026-12-29."));
            }
            new.due = due;
        }
        if let Some(who) = change.who {
            new.who = cut(&who, 80);
        }
        if let Some(state) = change.state {
            state_name(&state).ok_or_else(|| abort(400, "There is no such column."))?;
            new.state = state;
            // Whoever starts something works on it.
            if new.state == "doing" && new.who.is_empty() {
                new.who = by.to_string();
            }
        }
        if new.state != old.state {
            new.since = now();
            let name = state_name(&new.state).unwrap_or_default();
            log(&tx, new.id, by, "state", name, true).await?;
        }
        for (what, old, new_value) in [
            ("who", &old.who, &new.who),
            ("priority", &old.priority, &new.priority),
            ("due", &old.due, &new.due),
        ] {
            if old != new_value {
                log(&tx, new.id, by, what, new_value, false).await?;
            }
        }
        if new.text != old.text {
            log(&tx, new.id, by, "text", &old.text, false).await?;
        }
        if old.is_busy() && !(new.is_busy() && new.who == old.who) {
            let sql = "UPDATE staging_work SET ended = $2 WHERE ticket = $1 AND ended = 0";
            tx.run(sql, params![new.id, now()]).await?;
        }
        if new.is_busy() && !(old.is_busy() && new.who == old.who) {
            let sql = "INSERT INTO staging_work (ticket, who, began, ended) VALUES ($1, $2, $3, 0)";
            tx.run(sql, params![new.id, &new.who, now()]).await?;
        }
        let sql = "UPDATE staging_tickets SET text = $2, state = $3, priority = $4, who = $5, \
                   due = $6, since = $7 WHERE id = $1";
        let values = params![
            new.id,
            &new.text,
            &new.state,
            &new.priority,
            &new.who,
            &new.due,
            new.since
        ];
        tx.run(sql, values).await?;
        tx.commit().await?;
        Ok(new)
    }

    pub async fn note(&self, id: i64, by: &str, text: &str, shown: bool) -> Result<(), HttpError> {
        let text = words(text)?;
        self.ticket(id).await?;
        let tx = self.db().await?.begin().await?;
        log(&tx, id, by, "note", &text, shown).await?;
        Ok(tx.commit().await?)
    }

    /// The people who comment looked at what is ready: it is good, or it isn't yet.
    pub async fn answer(
        &self,
        by: &Guest,
        id: i64,
        good: bool,
        text: &str,
    ) -> Result<Ticket, HttpError> {
        if self.ticket(id).await?.state != "check" {
            return Err(abort(409, "There is nothing to check here now."));
        }
        if !good || !text.trim().is_empty() {
            self.note(id, &by.name, text, true).await?;
        }
        let state = if good { "done" } else { "new" };
        let change = Change {
            id,
            state: Some(state.to_string()),
            ..Change::default()
        };
        self.change(&by.name, change).await
    }

    /// Who worked on what since then.
    pub async fn work(&self, since: i64) -> Result<Vec<Work>, HttpError> {
        let sql = "SELECT ticket, who, began, ended FROM staging_work \
                   WHERE ended = 0 OR ended > $1 ORDER BY who, began";
        Ok(self.db().await?.all(sql, params![since]).await?)
    }

    pub async fn delete(&self, id: i64) -> Result<(), HttpError> {
        let tx = self.db().await?.begin().await?;
        for table in ["staging_pictures", "staging_log", "staging_work"] {
            let sql = format!("DELETE FROM {table} WHERE ticket = $1");
            tx.run(&sql, params![id]).await?;
        }
        let sql = "DELETE FROM staging_tickets WHERE id = $1";
        tx.run(sql, params![id]).await?;
        Ok(tx.commit().await?)
    }

    pub async fn erase_old(&self, days: i64) -> Result<usize, HttpError> {
        let sql = "SELECT * FROM staging_tickets WHERE state IN ('done', 'no') AND since < $1";
        let old = now() - days * DAY;
        let old: Vec<Ticket> = self.db().await?.all(sql, params![old]).await?;
        for ticket in &old {
            self.delete(ticket.id).await?;
        }
        Ok(old.len())
    }

    /// What they sent, or where their address is in the text.
    pub async fn about(&self, email: &str) -> Result<Vec<Ticket>, HttpError> {
        let email = email.trim().to_lowercase();
        let mut all = self.tickets().await?;
        all.retain(|ticket| {
            !email.is_empty()
                && [&ticket.sender, &ticket.text]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&email))
        });
        Ok(all)
    }
}

impl Ticket {
    /// For the people who comment: nothing about who does it or how urgent it is.
    pub fn for_guests(&self, said: &[Line]) -> Value {
        let said = said.iter().filter(|line| line.ticket == self.id);
        let said: Vec<Value> = said
            .map(|line| json!({ "by": line.who, "text": line.text }))
            .collect();
        json!({ "number": self.id, "text": self.text, "by": self.sender, "state": self.state,
                "sent": self.made, "answers": said })
    }

    /// For the board.
    pub fn for_board(&self) -> Value {
        let place: Value = serde_json::from_str(&self.place).unwrap_or_default();
        json!({ "id": self.id, "text": self.text, "page": self.page, "place": place,
                "sender": self.sender, "state": self.state, "priority": self.priority,
                "who": self.who, "due": self.due, "made": self.made, "since": self.since,
                "picture": self.has_picture == 1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_and_places() {
        assert!(is_picture("data:image/png;base64,iVBORw0KGgo="));
        for wrong in [
            "",
            "data:image/png;base64,",
            "data:image/svg+xml;base64,AAAA",
            "data:text/html;base64,AAAA",
            "data:image/png;base64,\"><script>",
            "https://example.com/a.png",
        ] {
            assert!(!is_picture(wrong), "{wrong}");
        }
        let area = Area {
            x: 0.9,
            y: -1.0,
            w: 0.5,
            h: f64::NAN,
        };
        let inside = area.inside();
        assert_eq!((inside.x, inside.y, inside.h), (0.9, 0.0, 0.0));
        assert!((inside.w - 0.1).abs() < 1e-9);
        assert!(is_day("") && is_day("2026-12-29") && !is_day("2026-13-01") && !is_day("soon"));
    }
}
