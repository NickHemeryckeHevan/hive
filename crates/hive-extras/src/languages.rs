//! The texts of a site in more languages, translated in the panel.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use cookie::{Cookie, SameSite};
use hive_admin::{
    Ctx, Head, Health, Job, Plugin, PluginInfo, Route, Screen, Setting, Settings, Wrong,
};
use hive_core::{
    Form, FromRequest, HttpError, IntoResponse, Method, OrAbort, Reply, Request, Response, header,
    json, request, try_request,
};
use hive_db::{Db, params};
use serde::Deserialize;
use tokio::sync::OnceCell;

use crate::util::{escape, file, is_site, panel_page};

/// Texts on one page of the panel.
const PER_PAGE: usize = 50;
/// The longest text.
const LONGEST: usize = 20_000;
/// Where a visitor's choice is kept.
const COOKIE: &str = "hive_language";

/// The texts of your site, in the languages you choose. People translate them in the panel, and it is on
/// the site at once.
///
/// ```ignore
/// let texts = Translations::new(db.clone())
///     .language("en", "English") // the first one is what you write in your code
///     .language("nl", "Nederlands")
///     .text("home.title", "Welcome");
/// let admin = Admin::new().plugin(texts.clone());
/// App::new().state(texts).with(admin) // then: state::<Translations>().get("home.title")
/// ```
///
/// A copy of it is the same one, so you can give it to your templates too.
#[derive(Clone)]
pub struct Translations(Arc<Inner>);

struct Inner {
    db: Db,
    made: OnceCell<()>,
    /// `nl` and `Nederlands`.
    languages: Vec<(String, String)>,
    texts: BTreeMap<String, String>,
    /// What people wrote in the panel, by language and key.
    written: RwLock<Written>,
}

type Written = HashMap<(String, String), String>;

#[derive(Deserialize)]
struct Row {
    key: String,
    language: String,
    text: String,
}

/// What the page in the panel shows.
struct Shown {
    language: String,
    search: String,
    missing: bool,
    page: usize,
}

impl Translations {
    /// It makes its own table, `text_texts`, next to yours.
    pub fn new(db: Db) -> Self {
        Self(Arc::new(Inner {
            db,
            made: OnceCell::new(),
            languages: Vec::new(),
            texts: BTreeMap::new(),
            written: RwLock::default(),
        }))
    }

    fn change(mut self, change: impl FnOnce(&mut Inner)) -> Self {
        let inner = Arc::get_mut(&mut self.0);
        change(inner.expect("add languages and texts before you copy `Translations`"));
        self
    }

    /// A language: its code, such as `nl` or `pt-br`, and what people call it.
    ///
    /// # Panics
    /// When the code is not one.
    pub fn language(self, code: &str, name: &str) -> Self {
        let fits = |c: char| c.is_ascii_lowercase() || c == '-';
        assert!(
            (2..=8).contains(&code.len()) && code.chars().all(fits),
            "`{code}` is no language code, such as `nl`"
        );
        self.change(|all| all.languages.push((code.to_string(), name.to_string())))
    }

    /// A text, in the first language.
    pub fn text(self, key: &str, text: &str) -> Self {
        self.change(|all| drop(all.texts.insert(key.to_string(), text.to_string())))
    }

    /// More at once: `.texts([("home.title", "Welcome"), ("home.more", "Read more")])`.
    pub fn texts<'a>(self, texts: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let texts = texts.into_iter();
        self.change(|all| {
            all.texts
                .extend(texts.map(|(key, text)| (key.to_string(), text.to_string())));
        })
    }

    /// The text in the language of this visitor.
    pub fn get(&self, key: &str) -> String {
        self.get_in(&self.current(), key)
    }

    /// The text in this language, or in the first one if nobody translated it yet.
    pub fn get_in(&self, language: &str, key: &str) -> String {
        let written = self.written();
        let find = |language: &str| written.get(&(language.to_string(), key.to_string()));
        let found = find(language).or_else(|| find(self.0.first()));
        let found = found.or_else(|| self.0.texts.get(key));
        found.map_or(key, String::as_str).to_string()
    }

    /// The language of this visitor: the one the address starts with (`/nl/about`), the one they
    /// chose (`?language=nl`, which is remembered), one their browser asks for, or the first.
    pub fn current(&self) -> String {
        let first = self.0.first();
        let Some(req) = try_request() else {
            return first.to_string();
        };
        let known = |code: &str| self.0.known(code).map(str::to_string);
        let start = req.path().split('/').nth(1).and_then(known);
        let chosen = || req.arg("language").as_deref().and_then(known);
        let kept = || req.cookie(COOKIE).and_then(known);
        let wanted = || self.0.wanted(req.header("accept-language")?);
        let found = start.or_else(chosen).or_else(kept).or_else(wanted);
        found.unwrap_or_else(|| first.to_string())
    }

    /// The languages, as code and name, for a list to choose from.
    pub fn languages(&self) -> &[(String, String)] {
        &self.0.languages
    }

    fn written(&self) -> std::sync::RwLockReadGuard<'_, Written> {
        let written = self.0.written.read();
        written.unwrap_or_else(PoisonError::into_inner)
    }

    async fn load(&self) -> Result<(), HttpError> {
        let rows: Vec<Row> = self
            .0
            .db
            .all("SELECT key, language, text FROM text_texts", params![])
            .await?;
        let rows = rows
            .into_iter()
            .map(|row| ((row.language, row.key), row.text));
        let new = rows.collect();
        *self
            .0
            .written
            .write()
            .unwrap_or_else(PoisonError::into_inner) = new;
        Ok(())
    }

    /// The table, and what is in it.
    async fn ready(&self) -> Result<(), HttpError> {
        let make = || async {
            let sql = "CREATE TABLE IF NOT EXISTS text_texts (key TEXT NOT NULL, \
                       language TEXT NOT NULL, text TEXT NOT NULL, PRIMARY KEY (language, key))";
            // Two servers that start together can both try to make it.
            if let Err(first) = self.0.db.run(sql, params![]).await {
                tokio::time::sleep(Duration::from_millis(200)).await;
                self.0.db.run(sql, params![]).await.map_err(|_| first)?;
            }
            self.load().await
        };
        self.0.made.get_or_try_init(make).await.map(drop)
    }

    /// Texts without a translation, for each language but the first.
    fn missing(&self) -> Vec<(&str, usize)> {
        let written = self.written();
        let others = self.0.languages.iter().skip(1);
        let count = others.map(|(code, name)| {
            let without = self.0.texts.keys().filter(|key| {
                let key = (code.clone(), (*key).clone());
                !written.contains_key(&key)
            });
            (name.as_str(), without.count())
        });
        count.collect()
    }

    async fn save(&self, language: &str, texts: Vec<(String, String)>) -> Result<usize, HttpError> {
        let mut many = 0;
        let tx = self.0.db.begin().await?;
        for (key, text) in texts {
            // Browsers send line ends in another way.
            let text = text.replace("\r\n", "\n").trim().to_string();
            let known = self.0.texts.get(&key).or_404()?;
            let now = self
                .written()
                .get(&(language.to_string(), key.clone()))
                .cloned();
            let empty = text.is_empty() || (language == self.0.first() && text == known.trim());
            if text.len() > LONGEST {
                return Err(hive_core::abort(400, "A text can't be that long."));
            }
            if empty && now.is_some() {
                let sql = "DELETE FROM text_texts WHERE language = $1 AND key = $2";
                tx.run(sql, params![language, key]).await?;
            } else if !empty && now.as_ref() != Some(&text) {
                let sql = "INSERT INTO text_texts (language, key, text) VALUES ($1, $2, $3) \
                           ON CONFLICT (language, key) DO UPDATE SET text = excluded.text";
                tx.run(sql, params![language, key, text]).await?;
            } else {
                continue;
            }
            many += 1;
        }
        tx.commit().await?;
        self.load().await?;
        Ok(many)
    }

    /// The page in the panel: a list with a box for each text. It works without JavaScript.
    fn page(&self, shown: &Shown, said: Option<&str>) -> Response {
        let Shown {
            language,
            search,
            missing,
            page,
        } = shown;
        let written = self.written();
        let is_first = language == self.0.first();
        let small = search.to_lowercase();
        let mut found: Vec<_> = self
            .0
            .texts
            .iter()
            .filter_map(|(key, text)| {
                let own = written
                    .get(&(language.clone(), key.clone()))
                    .map(String::as_str);
                let source = written
                    .get(&(self.0.first().to_string(), key.clone()))
                    .unwrap_or(text);
                let fits = [key.as_str(), source, own.unwrap_or_default()]
                    .iter()
                    .any(|t| t.to_lowercase().contains(&small));
                (fits && !(*missing && own.is_some())).then_some((key, source.as_str(), own))
            })
            .collect();
        let total = found.len();
        let pages = total.div_ceil(PER_PAGE).max(1);
        let page = (*page).clamp(1, pages);
        found = found
            .into_iter()
            .skip((page - 1) * PER_PAGE)
            .take(PER_PAGE)
            .collect();

        let mut html = String::new();
        if let Some(said) = said {
            let _ = write!(
                html,
                "<p class=\"notice\" role=\"status\">{}</p>",
                escape(said)
            );
        }
        html.push_str("<div class=\"tools\"><form class=\"search\" role=\"search\" action=\"texts\"><label>Language <select name=\"language\">");
        for (code, name) in &self.0.languages {
            let chosen = if code == language { " selected" } else { "" };
            let _ = write!(
                html,
                "<option value=\"{code}\"{chosen}>{}</option>",
                escape(name)
            );
        }
        let only = if *missing { " checked" } else { "" };
        let _ = write!(
            html,
            "</select></label> <input type=\"search\" name=\"q\" value=\"{}\" aria-label=\"Search\" placeholder=\"Search\"> ",
            escape(search)
        );
        if !is_first {
            let _ = write!(
                html,
                "<label><input type=\"checkbox\" name=\"missing\" value=\"true\"{only}> Only what is missing</label> "
            );
        }
        html.push_str("<button>Show</button></form></div>");
        let address = |page: usize| {
            let pairs = [
                ("language", language.as_str()),
                ("q", search),
                ("missing", if *missing { "true" } else { "" }),
            ];
            let query = form_urlencoded::Serializer::new(String::new())
                .extend_pairs(pairs)
                .append_pair("page", &page.to_string())
                .finish();
            escape(&format!("texts?{query}"))
        };
        if found.is_empty() {
            let empty = if *missing && search.is_empty() {
                "Everything is translated."
            } else {
                "Nothing found."
            };
            let _ = write!(html, "<p class=\"empty\">{empty}</p>");
        } else {
            let _ = write!(
                html,
                "<form method=\"post\" action=\"{}\" class=\"card\">",
                address(page)
            );
            for (key, source, own) in &found {
                let (at, rows) = (
                    escape(key),
                    (source.len() / 80 + source.lines().count()).clamp(1, 12),
                );
                let value = own.unwrap_or(if is_first { source } else { "" });
                let _ = write!(
                    html,
                    "<div class=\"field\"><label for=\"t-{at}\">{}</label><p class=\"help\" id=\"h-{at}\">{at}</p>\
                     <textarea id=\"t-{at}\" name=\"{at}\" rows=\"{rows}\" maxlength=\"{LONGEST}\" lang=\"{language}\" aria-describedby=\"h-{at}\">{}</textarea></div>",
                    escape(source),
                    escape(value)
                );
            }
            html.push_str(
                "<div class=\"actions\"><button class=\"main\">Save</button></div></form>",
            );
        }
        if pages > 1 {
            html.push_str("<nav class=\"pages\" aria-label=\"Pages\">");
            if page > 1 {
                let _ = write!(html, "<a href=\"{}\">Previous</a> ", address(page - 1));
            }
            let _ = write!(html, "<span>Page {page} of {pages}</span>");
            if page < pages {
                let _ = write!(html, " <a href=\"{}\">Next</a>", address(page + 1));
            }
            html.push_str("</nav>");
        }
        panel_page("Translations", &html)
    }
}

impl Inner {
    fn first(&self) -> &str {
        self.languages.first().map_or("en", |(code, _)| code)
    }

    fn known(&self, code: &str) -> Option<&str> {
        let all = self.languages.iter().map(|(code, _)| code.as_str());
        all.into_iter()
            .find(|known| known.eq_ignore_ascii_case(code))
    }

    /// The best one in `nl-BE,nl;q=0.9,en;q=0.8`.
    fn wanted(&self, header: &str) -> Option<String> {
        let mut all: Vec<(f32, &str)> = header
            .split(',')
            .take(20)
            .filter_map(|part| {
                let (code, rest) = part.split_once(';').unwrap_or((part, ""));
                let much = rest
                    .trim()
                    .strip_prefix("q=")
                    .map_or(1.0, |q| q.parse().unwrap_or(0.0));
                (much > 0.0).then_some((much, code.trim()))
            })
            .collect();
        all.sort_by(|a, b| b.0.total_cmp(&a.0));
        // `nl-BE` is happy with `nl`.
        let find = |code: &str| {
            self.known(code)
                .or_else(|| self.known(code.split('-').next()?))
        };
        all.into_iter()
            .find_map(|(_, code)| find(code))
            .map(str::to_string)
    }
}

impl Plugin for Translations {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("text", "Translations")
            .about("Change the texts of the site, and translate them.")
            .group("Site")
            .icon("globe")
            .screen("Texts")
            .setting(Setting::text("site", "Address of your site").help(
                "Such as https://example.com. With it, search engines hear that /nl/about and \
                 /en/about are the same page. Leave it empty if your addresses have no language.",
            ))
    }

    fn missing(&self) -> Option<String> {
        let empty = self.0.languages.is_empty() || self.0.texts.is_empty();
        empty.then(|| "The app doesn't say yet which languages and texts there are.".to_string())
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let site = settings.get("site").trim().trim_end_matches('/');
        match site.is_empty() || is_site(site) {
            true => Ok(()),
            false => Err(Wrong::at(
                "site",
                "Only https:// and the name of the site, without a page.",
            )),
        }
    }

    async fn on_request(&self, _ctx: &Ctx) -> Result<Option<Response>, HttpError> {
        self.ready().await?;
        let req = request();
        if let Some(code) = req
            .arg("language")
            .as_deref()
            .and_then(|code| self.0.known(code))
        {
            let cookie = Cookie::build((COOKIE, code.to_string())).path("/");
            let cookie = cookie.same_site(SameSite::Lax).permanent();
            req.cookies.add(cookie.build());
        }
        Ok(None)
    }

    fn page_head(&self, settings: &Settings, path: &str, head: &mut Head) {
        let site = settings.get("site").trim().trim_end_matches('/');
        let mut parts = path.trim_start_matches('/').splitn(2, '/');
        let code = parts.next().unwrap_or_default();
        if site.is_empty() || self.0.known(code).is_none() {
            return;
        }
        let rest = parts
            .next()
            .map_or(String::new(), |rest| format!("/{rest}"));
        for (code, _) in &self.0.languages {
            head.alternate(code, &format!("{site}/{code}{rest}"));
        }
    }

    fn routes(&self) -> Vec<Route> {
        vec![
            Route::get("texts.json").per_minute(300),
            Route::get("text.js").per_minute(300),
        ]
    }

    async fn on_route(&self, _ctx: &Ctx, path: &str, _req: Request) -> Reply {
        if path == "text.js" {
            return Ok(file(include_str!("../web/text.js"), "text/javascript"));
        }
        self.ready().await?;
        let language = self.current();
        let texts: BTreeMap<&String, String> = self
            .0
            .texts
            .keys()
            .map(|key| (key, self.get_in(&language, key)))
            .collect();
        let languages = self
            .0
            .languages
            .iter()
            .map(|(code, name)| json!({ "code": code, "name": name }));
        let languages: Vec<_> = languages.collect();
        let answer = json!({ "language": language, "languages": languages, "texts": texts });
        Ok(answer
            .into_response()
            .header(header::CACHE_CONTROL, "no-cache"))
    }

    fn jobs(&self) -> Vec<Job> {
        let minute = Duration::from_secs(60);
        vec![Job::every(
            minute,
            "load",
            "Read what was changed on another server",
        )]
    }

    async fn run_job(&self, _ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        self.ready().await?;
        self.load().await?;
        Ok("Up to date".to_string())
    }

    fn health(&self, _settings: &Settings) -> Health {
        Health::Ok
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        self.ready().await?;
        let missing = self.missing();
        let missing: Vec<String> = missing
            .iter()
            .filter(|(_, many)| *many > 0)
            .map(|(name, many)| format!("{name}: {many}"))
            .collect();
        let screen = match missing.is_empty() {
            true => Screen::new(),
            false => Screen::new().text(format!(
                "Not translated yet: {}. Visitors see the first language there.",
                missing.join(", ")
            )),
        };
        Ok(screen.page("texts", "The texts of the site"))
    }

    async fn on_panel(&self, _ctx: &Ctx, path: &str, req: Request) -> Reply {
        if path != "texts" {
            return Err(HttpError::not_found("Not Found"));
        }
        self.ready().await?;
        let args = request();
        let arg = |name| args.arg(name).unwrap_or_default();
        let second = self
            .0
            .languages
            .get(1)
            .map_or(self.0.first(), |(code, _)| code);
        let language = self.0.known(&arg("language")).unwrap_or(second).to_string();
        let shown = Shown {
            missing: arg("missing") == "true" && language != self.0.first(),
            language,
            search: arg("q").trim().to_string(),
            page: arg("page").parse().unwrap_or(1),
        };
        if req.method() != Method::POST {
            return Ok(self.page(&shown, None));
        }
        let texts = Form::<Vec<(String, String)>>::from_request(req).await?.0;
        let said = match self.save(&shown.language, texts).await? {
            0 => "Nothing was changed.".to_string(),
            1 => "1 text was saved.".to_string(),
            many => format!("{many} texts were saved."),
        };
        Ok(self.page(&shown, Some(&said)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_a_browser_asks_for() {
        let texts = Translations::new(Db::memory())
            .language("en", "English")
            .language("nl", "Nederlands")
            .language("pt-br", "Português");
        let wanted = |header| texts.0.wanted(header);
        assert_eq!(wanted("nl-BE,nl;q=0.9,en;q=0.8").as_deref(), Some("nl"));
        assert_eq!(wanted("fr, en;q=0.2, nl;q=0.7").as_deref(), Some("nl"));
        assert_eq!(wanted("pt-BR").as_deref(), Some("pt-br"));
        assert_eq!(wanted("nl;q=0, de"), None);
        assert_eq!(wanted("*;;;q=x,"), None);
        assert_eq!(texts.get_in("nl", "none"), "none");
    }
}
