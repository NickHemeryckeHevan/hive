//! Looking in the database from the panel.

use std::fmt::Write;
use std::time::Duration;

use hive_admin::{Ctx, Need, Plugin, PluginInfo, Screen, admin};
use hive_core::{
    Form, FromRequest, HttpError, Method, Reply, Request, Response, abort, header, request,
};
use hive_db::{Db, DbError, Seen, params};

use crate::util::{escape, panel_page};

const PER_PAGE: usize = 50;
/// What a question shows, and how much of it goes in a file.
const SHOWN: usize = 200;
const IN_A_FILE: usize = 50_000;
/// Longer texts are cut off on the page, and not in a file.
const LONGEST: usize = 200;
const LIMIT: Duration = Duration::from_secs(15);
/// Counting a large table can take long, and the page does without.
const COUNTING: Duration = Duration::from_secs(2);
const CHANGES: &[&str] = &[
    "INSERT", "UPDATE", "DELETE", "REPLACE", "WITH", "CREATE", "ALTER", "DROP", "TRUNCATE",
];

/// Shows the tables of the database in the panel, and answers questions in SQL. Only people with full
/// rights see it.
///
/// ```ignore
/// Admin::new().plugin(Tables::new(db.clone()))
/// ```
///
/// It only reads, unless you add [`may_change`](Self::may_change).
pub struct Tables {
    db: Option<Db>,
    #[cfg(feature = "mongodb")]
    mongo: Option<hive_mongo::Mongo>,
    may_change: bool,
}

impl Tables {
    pub fn new(db: Db) -> Self {
        Self {
            db: Some(db),
            #[cfg(feature = "mongodb")]
            mongo: None,
            may_change: false,
        }
    }

    /// Only the collections of MongoDB.
    #[cfg(feature = "mongodb")]
    pub fn of_mongo(mongo: hive_mongo::Mongo) -> Self {
        Self {
            db: None,
            mongo: Some(mongo),
            may_change: false,
        }
    }

    /// Also the collections of MongoDB. They can only be read.
    #[cfg(feature = "mongodb")]
    pub fn mongo(mut self, mongo: hive_mongo::Mongo) -> Self {
        self.mongo = Some(mongo);
        self
    }

    /// Also let people change data with SQL. There is no way back from that but a backup.
    pub fn may_change(mut self) -> Self {
        self.may_change = true;
        self
    }

    fn db(&self) -> Result<&Db, HttpError> {
        let none = || HttpError::not_found("There is no SQL database.");
        self.db.as_ref().ok_or_else(none)
    }
}

/// A name in SQL: `shop."Order"`.
fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A text in SQL.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\0', "").replace('\'', "''"))
}

/// Only what the database says about it, and not the question again.
fn why(error: DbError) -> HttpError {
    match error {
        DbError::Query { message, .. } => abort(400, format!("{message}.")),
        DbError::Connect(_) => error.into(),
        other => abort(400, other.to_string()),
    }
}

/// A table: its schema, if it has one, and its name.
#[derive(Debug, Clone, PartialEq)]
struct Table {
    schema: Option<String>,
    name: String,
}

impl Table {
    /// How people and addresses name it. The schema where everything normally is, is left out.
    fn label(&self) -> String {
        match self.schema.as_deref() {
            None | Some("public") => self.name.clone(),
            Some(schema) => format!("{schema}.{}", self.name),
        }
    }

    fn in_sql(&self) -> String {
        match &self.schema {
            None => quoted(&self.name),
            Some(schema) => format!("{}.{}", quoted(schema), quoted(&self.name)),
        }
    }
}

/// What someone wants to see of a table.
#[derive(Debug, Clone, Default)]
struct Wanted {
    table: String,
    column: String,
    text: String,
    sort: String,
    down: bool,
    page: usize,
}

impl Wanted {
    fn from_request() -> Self {
        let args = request();
        let arg = |name| args.arg(name).unwrap_or_default();
        Self {
            table: arg("table"),
            column: arg("column"),
            text: arg("q").trim().to_string(),
            sort: arg("sort"),
            down: arg("down") == "true",
            page: arg("page").parse().unwrap_or(1).max(1),
        }
    }

    fn address(&self) -> String {
        let down = if self.down { "true" } else { "" };
        let page = self.page.to_string();
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("table", &self.table)
            .append_pair("column", &self.column)
            .append_pair("q", &self.text)
            .append_pair("sort", &self.sort)
            .append_pair("down", down)
            .append_pair("page", &page)
            .finish();
        escape(&format!("look?{query}"))
    }

    /// The question in SQL. Names of columns only come from the table itself.
    fn sql(&self, table: &Table, columns: &[String]) -> (String, String) {
        let known = |name: &String| columns.contains(name);
        let mut filter = String::new();
        if !self.text.is_empty() {
            let text = self.text.to_lowercase();
            let text = text
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let like = literal(&format!("%{text}%"));
            let one = |column: &String| {
                let column = quoted(column);
                format!("LOWER(CAST({column} AS TEXT)) LIKE {like} ESCAPE '\\'")
            };
            let parts: Vec<String> = match known(&self.column) {
                true => vec![one(&self.column)],
                false => columns.iter().map(one).collect(),
            };
            if !parts.is_empty() {
                filter = format!(" WHERE {}", parts.join(" OR "));
            }
        }
        let sort = match known(&self.sort) {
            true => {
                let down = if self.down { " DESC" } else { "" };
                format!(" ORDER BY {}{down}", quoted(&self.sort))
            }
            false => String::new(),
        };
        let from = format!("FROM {}{filter}", table.in_sql());
        let skip = (self.page - 1) * PER_PAGE;
        let sql = format!("SELECT * {from}{sort} LIMIT {} OFFSET {skip}", PER_PAGE + 1);
        (sql, format!("SELECT COUNT(*) {from}"))
    }
}

/// `1 row`, `7 rows`.
fn rows(count: u64) -> String {
    match count {
        1 => "1 row".to_string(),
        many => format!("{many} rows"),
    }
}

/// The values as an HTML table. `head` draws the name of a column.
fn draw(html: &mut String, seen: &Seen, head: impl Fn(&str) -> String) {
    html.push_str("<div class=\"table\" tabindex=\"0\" role=\"region\" aria-label=\"Rows\"><table><thead><tr>");
    for column in &seen.columns {
        html.push_str(&head(column));
    }
    html.push_str("</tr></thead><tbody>");
    for row in &seen.rows {
        html.push_str("<tr>");
        for value in row {
            match value {
                None => html.push_str("<td><i>empty</i></td>"),
                Some(text) => {
                    let short: String = text.chars().take(LONGEST).collect();
                    let dots = if short.len() < text.len() { "…" } else { "" };
                    let _ = write!(html, "<td>{}{dots}</td>", escape(&short));
                }
            }
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div>");
}

/// For a spreadsheet. A text that such a program would take for a formula gets a `'` in front.
fn csv(seen: &Seen) -> String {
    let cell = |text: &str| {
        let formula = text.starts_with(['=', '+', '-', '@', '\t', '\r']);
        let text = match formula && text.parse::<f64>().is_err() {
            true => format!("'{text}"),
            false => text.to_string(),
        };
        match text.contains(['"', ',', '\n', '\r', ';']) {
            true => format!("\"{}\"", text.replace('"', "\"\"")),
            false => text,
        }
    };
    let line = |all: &mut dyn Iterator<Item = &str>| {
        let all: Vec<String> = all.map(cell).collect();
        all.join(",") + "\r\n"
    };
    // The sign in front tells Excel that it is UTF-8.
    let mut file = String::from("\u{feff}");
    file += &line(&mut seen.columns.iter().map(String::as_str));
    for row in &seen.rows {
        file += &line(&mut row.iter().map(|value| value.as_deref().unwrap_or_default()));
    }
    file
}

impl Tables {
    async fn tables(&self) -> Result<Vec<Table>, HttpError> {
        let Some(db) = &self.db else {
            return Ok(Vec::new());
        };
        if db.is_postgres() {
            let sql = "SELECT table_schema, table_name FROM information_schema.tables \
                       WHERE table_schema NOT IN ('pg_catalog', 'information_schema') \
                       ORDER BY table_schema <> 'public', table_schema, table_name";
            let all: Vec<(String, String)> = db.all(sql, params![]).await?;
            let table = |(schema, name)| Table {
                schema: Some(schema),
                name,
            };
            return Ok(all.into_iter().map(table).collect());
        }
        let sql = "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') \
                   AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name";
        let all: Vec<String> = db.all(sql, params![]).await?;
        let table = |name| Table { schema: None, name };
        Ok(all.into_iter().map(table).collect())
    }

    /// The menu above every page.
    async fn menu(&self, html: &mut String, chosen: &str) -> Result<(), HttpError> {
        html.push_str("<div class=\"tools\">");
        let mut names: Vec<String> = self.tables().await?.iter().map(Table::label).collect();
        let of_mongo = self.collections().await?;
        names.extend(of_mongo.iter().map(|name| format!("{MONGO}{name}")));
        html.push_str(
            "<form class=\"search\" action=\"look\"><label>Table <select name=\"table\">",
        );
        for name in &names {
            let is = if name == chosen { " selected" } else { "" };
            let name = escape(name);
            let _ = write!(html, "<option value=\"{name}\"{is}>{name}</option>");
        }
        html.push_str("</select></label> <button>Open</button></form>");
        if self.db.is_some() {
            html.push_str("<a href=\"ask\">Ask a question in SQL</a>");
        }
        html.push_str("</div>");
        Ok(())
    }

    async fn look(&self, wanted: Wanted) -> Reply {
        #[cfg(feature = "mongodb")]
        if let Some(name) = wanted.table.strip_prefix(MONGO) {
            return self.look_in_mongo(&wanted, name).await;
        }
        let mut html = String::new();
        self.menu(&mut html, &wanted.table).await?;
        let tables = self.tables().await?;
        if wanted.table.is_empty() {
            html.push_str("<p class=\"empty\">Choose a table to see what is in it.</p>");
            return Ok(panel_page("Tables", &html));
        }
        let found = tables.iter().find(|table| table.label() == wanted.table);
        let Some(table) = found else {
            html.push_str("<p class=\"empty\">There is no such table.</p>");
            return Ok(panel_page("Tables", &html));
        };
        let db = self.db()?;
        let sql = format!("SELECT * FROM {} LIMIT 0", table.in_sql());
        let columns = db.look(&sql, 0, LIMIT).await.map_err(why)?.columns;

        let _ = write!(
            html,
            "<div class=\"tools\"><form class=\"search\" role=\"search\" action=\"look\">\
             <input type=\"hidden\" name=\"table\" value=\"{}\"><label>In <select name=\"column\">\
             <option value=\"\">every column</option>",
            escape(&wanted.table)
        );
        for column in &columns {
            let is = if *column == wanted.column {
                " selected"
            } else {
                ""
            };
            let column = escape(column);
            let _ = write!(html, "<option value=\"{column}\"{is}>{column}</option>");
        }
        let _ = write!(
            html,
            "</select></label> <input type=\"search\" name=\"q\" value=\"{}\" aria-label=\"Search\" \
             placeholder=\"Search\"> <button>Search</button></form></div>",
            escape(&wanted.text)
        );

        let (sql, count) = wanted.sql(table, &columns);
        let seen = db.look(&sql, PER_PAGE, LIMIT).await.map_err(why)?;
        let count = db.look(&count, 1, COUNTING).await.ok();
        let count = count.and_then(|seen| seen.rows.first()?.first()?.clone()?.parse().ok());
        if seen.rows.is_empty() {
            html.push_str("<p class=\"empty\">Nothing here.</p>");
        } else {
            if let Some(count) = count {
                let _ = write!(html, "<p>{}</p>", rows(count));
            }
            draw(&mut html, &seen, |column| {
                let here = wanted.sort == column;
                let next = Wanted {
                    sort: column.to_string(),
                    down: here && !wanted.down,
                    page: 1,
                    ..wanted.clone()
                };
                let sorted = match (here, wanted.down) {
                    (false, _) => "",
                    (true, false) => " aria-sort=\"ascending\"",
                    (true, true) => " aria-sort=\"descending\"",
                };
                let sign = match (here, wanted.down) {
                    (false, _) => "",
                    (true, false) => " ↑",
                    (true, true) => " ↓",
                };
                let (to, name) = (next.address(), escape(column));
                format!("<th scope=\"col\"{sorted}><a href=\"{to}\">{name}</a>{sign}</th>")
            });
        }
        pages(&mut html, &wanted, seen.more);
        Ok(panel_page(&wanted.table, &html))
    }

    /// The page for a question in SQL.
    async fn ask(&self, sql: &str, what: &str, sure: bool) -> Reply {
        let mut result = String::new();
        let problem = |html: &mut String, why: &str| {
            let _ = write!(
                html,
                "<p class=\"problem\" role=\"alert\">{}</p>",
                escape(why)
            );
        };
        match what {
            "" => {}
            "change" => match self.change(sql, sure).await {
                Ok(said) => {
                    let _ = write!(
                        result,
                        "<p class=\"notice\" role=\"status\">{}</p>",
                        escape(&said)
                    );
                }
                Err(why) if why.status.is_server_error() => return Err(why),
                Err(why) => problem(&mut result, &why.message),
            },
            _ => {
                let most = if what == "file" { IN_A_FILE } else { SHOWN };
                match self.db()?.look(sql, most, LIMIT).await.map_err(why) {
                    Ok(seen) if what == "file" => {
                        return Ok(Response::new(csv(&seen))
                            .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
                            .header(
                                header::CONTENT_DISPOSITION,
                                "attachment; filename=\"answer.csv\"",
                            )
                            .header(header::CACHE_CONTROL, "no-store"));
                    }
                    Ok(seen) if seen.rows.is_empty() => {
                        result.push_str("<p class=\"empty\" role=\"status\">No rows.</p>");
                    }
                    Ok(seen) => {
                        let more = if seen.more { "The first " } else { "" };
                        let count = rows(seen.rows.len() as u64);
                        let _ = write!(result, "<p role=\"status\">{more}{count}</p>");
                        draw(&mut result, &seen, |column| {
                            format!("<th scope=\"col\">{}</th>", escape(column))
                        });
                    }
                    Err(why) if why.status.is_server_error() => return Err(why),
                    Err(why) => problem(&mut result, &why.message),
                }
            }
        }

        let mut html = String::new();
        self.menu(&mut html, "").await?;
        let help = match self.may_change {
            true => "“Ask” and “Save as a file” only read. “Change data” can do anything.",
            false => "This only reads: nothing you write here can change the data.",
        };
        let _ = write!(
            html,
            "<form method=\"post\" action=\"ask\" class=\"card\"><div class=\"field\"><label for=\"sql\">Question \
             in SQL</label><p class=\"help\" id=\"sql-help\">{help}</p><textarea id=\"sql\" name=\"sql\" rows=\"6\" \
             spellcheck=\"false\" autocapitalize=\"off\" aria-describedby=\"sql-help\" required class=\"code\">{}</textarea></div><div class=\"actions\">\
             <button class=\"main\" name=\"do\" value=\"ask\">Ask</button>\
             <button name=\"do\" value=\"file\">Save as a file</button></div>",
            escape(sql)
        );
        if self.may_change {
            html.push_str(
                "<details><summary>Change data</summary><p><label><input type=\"checkbox\" name=\"sure\" \
                 value=\"true\"> I know that this can't be undone</label></p>\
                 <button name=\"do\" value=\"change\">Run it and change the data</button></details>",
            );
        }
        html.push_str("</form>");
        html.push_str(&result);
        Ok(panel_page("Ask a question", &html))
    }

    async fn change(&self, sql: &str, sure: bool) -> Result<String, HttpError> {
        if !self.may_change {
            return Err(abort(403, "Changing data is off."));
        }
        if !sure {
            return Err(abort(400, "Tick that you know it can't be undone."));
        }
        let word = sql.split_whitespace().next().unwrap_or_default();
        if !CHANGES.contains(&word.to_uppercase().as_str()) {
            let text = format!("Start with one of {}.", CHANGES.join(", "));
            return Err(abort(400, text));
        }
        let tx = self.db()?.begin().await?;
        let work = tokio::time::timeout(LIMIT, tx.run(sql, params![])).await;
        let late = |_| abort(400, "It took too long, so nothing was changed.");
        let count = work.map_err(late)?.map_err(why)?;
        tx.commit().await?;
        let who = admin().who().await.unwrap_or_default();
        // Not the question: that can have someone's data in it.
        tracing::warn!(
            "tables: {who} changed data with {}: {}",
            word.to_uppercase(),
            rows(count)
        );
        Ok(format!("Done: {} changed.", rows(count)))
    }
}

fn pages(html: &mut String, wanted: &Wanted, more: bool) {
    if wanted.page == 1 && !more {
        return;
    }
    html.push_str("<nav class=\"pages\" aria-label=\"Pages\">");
    let at = |page| {
        Wanted {
            page,
            ..wanted.clone()
        }
        .address()
    };
    if wanted.page > 1 {
        let _ = write!(html, "<a href=\"{}\">Previous</a> ", at(wanted.page - 1));
    }
    let _ = write!(html, "<span>Page {}</span>", wanted.page);
    if more {
        let _ = write!(html, " <a href=\"{}\">Next</a>", at(wanted.page + 1));
    }
    html.push_str("</nav>");
}

/// In front of the names of collections, as a table can have the same one.
const MONGO: &str = "mongodb: ";

#[cfg(not(feature = "mongodb"))]
impl Tables {
    async fn collections(&self) -> Result<Vec<String>, HttpError> {
        Ok(Vec::new())
    }
}

#[cfg(feature = "mongodb")]
impl Tables {
    async fn collections(&self) -> Result<Vec<String>, HttpError> {
        let Some(mongo) = &self.mongo else {
            return Ok(Vec::new());
        };
        let mut all = mongo.database().await?.list_collection_names().await?;
        all.retain(|name| !name.starts_with("system."));
        all.sort();
        Ok(all)
    }

    async fn look_in_mongo(&self, wanted: &Wanted, name: &str) -> Reply {
        use hive_mongo::bson::{Bson, Document, doc};

        let mut html = String::new();
        self.menu(&mut html, &wanted.table).await?;
        let Some(mongo) = self.mongo.as_ref().filter(|_| !name.starts_with("system.")) else {
            return Err(HttpError::not_found("There is no such collection."));
        };
        let _ = write!(
            html,
            "<form action=\"look\" class=\"card\" role=\"search\"><input type=\"hidden\" name=\"table\" value=\"{}\">\
             <div class=\"field\"><label for=\"q\">Filter</label><p class=\"help\" id=\"q-help\">Such as \
             {{ \"price\": {{ \"$gt\": 10 }} }}. Empty: everything.</p><textarea id=\"q\" name=\"q\" rows=\"2\" \
             spellcheck=\"false\" autocapitalize=\"off\" aria-describedby=\"q-help\" class=\"code\">{}</textarea></div><button>Search</button></form>",
            escape(&wanted.table),
            escape(&wanted.text)
        );
        let filter = match wanted.text.is_empty() {
            true => Ok(doc! {}),
            false => filter(&wanted.text),
        };
        let found = async {
            let collection = mongo.database().await?.collection::<Document>(name);
            let filter = filter.map_err(|why| abort(400, why))?;
            let mut found = collection
                .find(filter)
                .sort(doc! { "_id": -1 })
                .skip(((wanted.page - 1) * PER_PAGE) as u64)
                .limit(PER_PAGE as i64 + 1)
                .max_time(LIMIT)
                .await
                .map_err(|e| abort(400, format!("MongoDB says: {}", e.kind)))?;
            let mut all = Vec::new();
            while found.advance().await? {
                all.push(found.deserialize_current()?);
            }
            Ok::<_, HttpError>(all)
        };
        let mut found = match found.await {
            Err(why) if why.status.is_server_error() => return Err(why),
            Err(why) => {
                let why = escape(&why.message);
                let _ = write!(html, "<p class=\"problem\" role=\"alert\">{why}</p>");
                return Ok(panel_page(name, &html));
            }
            Ok(found) => found,
        };
        let more = found.len() > PER_PAGE;
        found.truncate(PER_PAGE);
        if found.is_empty() {
            html.push_str("<p class=\"empty\">Nothing here.</p>");
            return Ok(panel_page(name, &html));
        }
        // Not every document has the same fields.
        let mut columns = vec!["_id".to_string()];
        let mut known: std::collections::BTreeSet<String> = columns.iter().cloned().collect();
        for key in found.iter().flat_map(Document::keys) {
            if known.insert(key.clone()) {
                columns.push(key.clone());
            }
        }
        let show = |value: &Bson| match value {
            Bson::Null => None,
            Bson::String(text) => Some(text.clone()),
            Bson::ObjectId(id) => Some(id.to_hex()),
            Bson::DateTime(at) => at.try_to_rfc3339_string().ok(),
            other => Some(other.clone().into_relaxed_extjson().to_string()),
        };
        let row = |one: &Document| {
            columns
                .iter()
                .map(|key| one.get(key).and_then(show))
                .collect()
        };
        let seen = Seen {
            rows: found.iter().map(row).collect(),
            columns: columns.clone(),
            more,
        };
        draw(&mut html, &seen, |column| {
            format!("<th scope=\"col\">{}</th>", escape(column))
        });
        pages(&mut html, wanted, more);
        Ok(panel_page(name, &html))
    }
}

/// A filter that people typed. Not one that runs code on the server.
#[cfg(feature = "mongodb")]
fn filter(text: &str) -> Result<hive_mongo::bson::Document, String> {
    use hive_mongo::bson::Bson;

    fn runs_code(value: &Bson) -> bool {
        match value {
            Bson::Document(all) => all.iter().any(|(key, value)| {
                ["$where", "$function", "$accumulator"].contains(&key.as_str()) || runs_code(value)
            }),
            Bson::Array(all) => all.iter().any(runs_code),
            Bson::JavaScriptCode(_) | Bson::JavaScriptCodeWithScope(_) => true,
            _ => false,
        }
    }
    let json: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("This is not JSON: {e}."))?;
    let value = Bson::try_from(json).map_err(|e| format!("This is not a filter: {e}."))?;
    if runs_code(&value) {
        return Err("A filter can't run code.".to_string());
    }
    match value {
        Bson::Document(filter) => Ok(filter),
        _ => Err("Write it between { and }.".to_string()),
    }
}

impl Plugin for Tables {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("table", "Tables")
            .about("Look in the database, and ask it questions in SQL.")
            .group("Tools")
            .icon("list")
            .screen("Tables")
    }

    fn needs(&self) -> Vec<Need> {
        let mut needs = vec![Need::ReadsPeople];
        if self.may_change {
            needs.push(Need::Other(
                "Can change and erase everything in the database.".to_string(),
            ));
        }
        needs
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        Ok(match admin().has_full_rights().await {
            true => Screen::new().page("look", "The tables of the database"),
            false => Screen::new().text("Only people with full rights can look in the database."),
        })
    }

    async fn on_panel(&self, _ctx: &Ctx, path: &str, req: Request) -> Reply {
        if !admin().has_full_rights().await {
            return Err(abort(
                403,
                "Only people with full rights can look in the database.",
            ));
        }
        match path {
            "look" => self.look(Wanted::from_request()).await,
            "ask" if req.method() == Method::POST => {
                let form = Form::<Vec<(String, String)>>::from_request(req).await?.0;
                let get = |name: &str| {
                    form.iter()
                        .find(|(key, _)| key == name)
                        .map_or("", |(_, v)| v)
                };
                self.ask(get("sql"), get("do"), get("sure") == "true").await
            }
            "ask" => self.ask("", "", false).await,
            _ => Err(HttpError::not_found("Not Found")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_people_type_stays_a_text() {
        let table = Table {
            schema: None,
            name: "a\"b".into(),
        };
        let wanted = Wanted {
            column: "size".into(),
            text: "50%_'; DROP".into(),
            sort: "x; DROP".into(),
            page: 3,
            ..Wanted::default()
        };
        let (sql, _) = wanted.sql(&table, &["name".into(), "size".into()]);
        assert_eq!(
            sql,
            "SELECT * FROM \"a\"\"b\" WHERE LOWER(CAST(\"size\" AS TEXT)) LIKE '%50\\%\\_''; drop%' ESCAPE '\\' \
             LIMIT 51 OFFSET 100"
        );
    }

    #[test]
    fn a_file_for_a_spreadsheet() {
        let text = |text: &str| Some(text.to_string());
        let seen = Seen {
            columns: vec!["a".into(), "b".into()],
            rows: vec![
                vec![text("=1+1"), text("-5")],
                vec![None, text("say \"hi\", you")],
            ],
            more: false,
        };
        assert_eq!(
            csv(&seen),
            "\u{feff}a,b\r\n'=1+1,-5\r\n,\"say \"\"hi\"\", you\"\r\n"
        );
    }

    #[cfg(feature = "mongodb")]
    #[test]
    fn a_filter_runs_no_code() {
        assert!(filter(r#"{ "price": { "$gt": 10 } }"#).is_ok());
        assert!(filter(r#"{ "$where": "sleep(1000)" }"#).is_err());
        assert!(filter(r#"{ "$or": [{ "$expr": { "$function": {} } }] }"#).is_err());
        assert!(filter("[1]").is_err() && filter("price > 10").is_err());
    }
}
