//! Plugins: extra features that are compiled into the program and switched on in the panel.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use hive_core::{HttpError, Method, Reply, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hooks::AdminHandle;

/// Something people can switch on in the plugin store of the panel.
///
/// ```ignore
/// struct Verification;
///
/// impl Plugin for Verification {
///     fn info(&self) -> PluginInfo {
///         PluginInfo::new("verification", "Site verification")
///             .about("Shows a search engine that this site is yours.")
///             .setting(Setting::text("code", "Code").required())
///     }
///     fn head(&self, settings: &Settings, head: &mut Head) {
///         head.meta("site-verification", settings.get("code"));
///     }
/// }
///
/// Admin::new().plugin(Verification)
/// ```
///
/// Only `info` is needed; everything else does nothing unless you write it. It only runs while the
/// plugin is on (but see [`find_person`](Plugin::find_person) and [`try_out`](Plugin::try_out)),
/// and never on the pages of the panel itself: a plugin that breaks the site can always be
/// switched off.
pub trait Plugin: Send + Sync + 'static {
    fn info(&self) -> PluginInfo;

    // --- before it is switched on ---

    /// What people should know before they switch it on. The store shows it in plain words.
    fn needs(&self) -> Vec<Need> {
        Vec::new()
    }

    /// What the server still needs before this can work, such as an environment variable. Empty
    /// required settings are noticed without this.
    fn missing(&self) -> Option<String> {
        None
    }

    /// Look at settings before they are saved, and again before it is switched on:
    /// `Err(Wrong::at("url", "Start with https://"))`.
    fn check(&self, _settings: &Settings) -> Result<(), Wrong> {
        Ok(())
    }

    /// The button "Try it", for people who set it up. It gets the saved settings, also while the
    /// plugin is off, and answers in one sentence. Only asked for with [`PluginInfo::try_out`].
    fn try_out(&self, _ctx: &Ctx) -> impl Future<Output = Result<String, HttpError>> + Send {
        async { Ok(String::new()) }
    }

    // --- on the site ---

    /// Before every request to the site. `Some` answers it, for example with a redirect.
    /// `hive::request()` and `session()` work here.
    fn on_request(
        &self,
        _ctx: &Ctx,
    ) -> impl Future<Output = Result<Option<Response>, HttpError>> + Send {
        async { Ok(None) }
    }

    /// Public addresses of its own, below `/_p/<key>/`: a feed, a webhook in, the data of a
    /// widget. They don't exist (404) while it is off.
    fn routes(&self) -> Vec<Route> {
        Vec::new()
    }

    /// Answer one of the [`routes`](Plugin::routes); `path` is the one you gave it.
    fn on_route(
        &self,
        _ctx: &Ctx,
        _path: &str,
        _req: Request,
    ) -> impl Future<Output = Reply> + Send {
        async { Err(HttpError::not_found("Not Found")) }
    }

    /// Tags for the `<head>` of every page. Asked again when the settings change, not for every
    /// page.
    fn head(&self, _settings: &Settings, _head: &mut Head) {}

    /// Tags for the `<head>` of the page at this path only, such as its description. Asked for
    /// every page that is sent, so look at what you know already.
    fn page_head(&self, _settings: &Settings, _path: &str, _head: &mut Head) {}

    /// Data for something your frontend draws. It gets it from `/_p/browser.json`, with the kind
    /// of consent it needs. Asked again when the settings change.
    fn widget(&self, _settings: &Settings) -> Option<Widget> {
        None
    }

    // --- in the background ---

    /// Work that comes back, such as fetching new reviews every hour.
    fn jobs(&self) -> Vec<Job> {
        Vec::new()
    }

    /// Do one of the [`jobs`](Plugin::jobs), and say how it went: "12 reviews fetched". The panel
    /// shows that, and the error if it fails: keep secrets out of it.
    fn run_job(
        &self,
        _ctx: &Ctx,
        _key: &str,
    ) -> impl Future<Output = Result<String, HttpError>> + Send {
        async { Ok(String::new()) }
    }

    /// Something happened: `admin().event("order.created", &order)`, or another plugin said so.
    /// Runs in the background; an error is logged.
    fn on_event(
        &self,
        _ctx: &Ctx,
        _name: &str,
        _data: &Value,
    ) -> impl Future<Output = Result<(), HttpError>> + Send {
        async { Ok(()) }
    }

    /// The events it sends with [`Ctx::emit`], so people can choose from them elsewhere.
    fn events(&self) -> Vec<Event> {
        Vec::new()
    }

    // --- in the panel ---

    /// Whether it does its work. A warning is shown in the store and counted on the first screen.
    /// Look at what you know already: this runs for every page of the panel.
    fn health(&self, _settings: &Settings) -> Health {
        Health::Ok
    }

    /// What its own screen shows; only asked for with [`PluginInfo::screen`].
    fn screen(&self, _ctx: &Ctx) -> impl Future<Output = Result<Screen, HttpError>> + Send {
        async { Ok(Screen::new()) }
    }

    /// Answer the pages of [`Screen::page`] and what they ask for, with `GET` or `POST`. Only people
    /// who are logged in to the panel get here.
    ///
    /// Addresses in a page are relative: `save` comes back here with the path `save`. Scripts and
    /// styles must be files of their own, and `../panel.css` gives a page the look of the panel.
    fn on_panel(
        &self,
        _ctx: &Ctx,
        _path: &str,
        _req: Request,
    ) -> impl Future<Output = Reply> + Send {
        async { Err(HttpError::not_found("Not Found")) }
    }

    // --- privacy ---

    /// Everything it keeps about the person with this email address. Also asked while it is off:
    /// what it kept is still there. The panel offers this if a plugin [`Need::ReadsPeople`].
    fn find_person(
        &self,
        _ctx: &Ctx,
        _email: &str,
    ) -> impl Future<Output = Result<Vec<Found>, HttpError>> + Send {
        async { Ok(Vec::new()) }
    }

    /// Erase everything [`find_person`](Plugin::find_person) finds, and say how many things.
    fn erase_person(
        &self,
        _ctx: &Ctx,
        _email: &str,
    ) -> impl Future<Output = Result<usize, HttpError>> + Send {
        async { Ok(0) }
    }
}

/// What a plugin works with. Settings are read from it directly: `ctx.get("url")`.
pub struct Ctx {
    pub(crate) key: String,
    pub(crate) settings: Arc<Settings>,
    pub(crate) admin: AdminHandle,
    /// How many events led to this one.
    pub(crate) depth: u8,
}

impl Ctx {
    /// Tell the app's other plugins that something happened. Declare it in [`Plugin::events`].
    pub fn emit(&self, name: impl Into<String>, data: &impl Serialize) {
        let from = Some(self.key.as_str());
        self.admin.send(name.into(), data, self.depth + 1, from);
    }
}

impl Deref for Ctx {
    type Target = Settings;

    fn deref(&self) -> &Settings {
        &self.settings
    }
}

/// Something people should know before they switch a plugin on.
#[derive(Debug, Clone, PartialEq)]
pub enum Need {
    /// It sees or keeps data about people.
    ReadsPeople,
    /// It sends data to this service, in words: "Example Mail".
    SendsTo(String),
    /// Every use costs money, at a service you have an account with.
    CostsMoney,
    /// The browser of a visitor loads from this host: `widget.example.com`, or `*.example.com`.
    /// Only what is declared here is added to the `Content-Security-Policy` of the site, and only
    /// while the plugin is on. Scripts from other hosts are left out of the page.
    LoadsInBrowser(String),
    /// It has public pages. Said by itself for a plugin with [`Plugin::routes`].
    PublicPages,
    /// Anything else, as a sentence: "Works only with the Belgian post."
    Other(String),
}

impl Need {
    /// As the plugin store says it.
    pub fn in_words(&self) -> String {
        match self {
            Self::ReadsPeople => "Sees data about people.".to_string(),
            Self::SendsTo(service) => format!("Sends data to {service}."),
            Self::CostsMoney => "Using it costs money.".to_string(),
            Self::LoadsInBrowser(host) => {
                format!("Visitors' browsers load something from {host}.")
            }
            Self::PublicPages => "Has public addresses of its own.".to_string(),
            Self::Other(sentence) => sentence.clone(),
        }
    }
}

/// Why settings can't be saved. A text is enough: `Err("Fill in one of the two".into())`.
#[derive(Debug, Clone, PartialEq)]
pub struct Wrong {
    pub(crate) key: Option<String>,
    pub(crate) message: String,
}

impl Wrong {
    /// It is about this setting, so the message goes beside it.
    pub fn at(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            key: Some(key.into()),
            message: message.into(),
        }
    }
}

impl From<String> for Wrong {
    fn from(message: String) -> Self {
        Self { key: None, message }
    }
}

impl From<&str> for Wrong {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// How a plugin is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum Health {
    Ok,
    /// Someone should look at it, and why.
    Warning(String),
}

/// Work that comes back. Two runs of the same job never overlap; every server does its own.
#[derive(Debug, Clone)]
pub struct Job {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) every: Duration,
    pub(crate) limit: Duration,
}

impl Job {
    /// `Job::every(Duration::from_secs(3600), "fetch", "Fetch new reviews")`. The first run is
    /// some seconds after the plugin is switched on or the server starts.
    pub fn every(every: Duration, key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            every: every.max(Duration::from_secs(1)),
            limit: Duration::from_secs(60),
        }
    }

    /// How long one run may take, a minute by default. After that it is stopped.
    pub fn limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }
}

/// A public address of a plugin.
#[derive(Debug, Clone)]
pub struct Route {
    pub(crate) method: Method,
    pub(crate) path: String,
    pub(crate) per_minute: u32,
}

impl Route {
    fn new(method: Method, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            per_minute: 60,
        }
    }

    /// `Route::get("feed.xml")` is `/_p/<key>/feed.xml`.
    pub fn get(path: impl Into<String>) -> Self {
        Self::new(Method::GET, path)
    }

    /// Any server can call it: check a signature, or what they send. A page of another site can't,
    /// because of the protection that comes with sessions.
    pub fn post(path: impl Into<String>) -> Self {
        Self::new(Method::POST, path)
    }

    /// How often one visitor may ask it, 60 times a minute by default.
    pub fn per_minute(mut self, times: u32) -> Self {
        self.per_minute = times.max(1);
        self
    }
}

/// An event that can happen, for lists to choose from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub name: String,
    pub about: String,
}

impl Event {
    /// `Event::new("review.new", "Someone wrote a review")`
    pub fn new(name: impl Into<String>, about: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            about: about.into(),
        }
    }
}

/// Whether `order.created` is one of `order.created`, `order.*` or `*`.
#[cfg(any(feature = "webhook", feature = "uploads"))]
pub(crate) fn hears(wanted: &str, name: &str) -> bool {
    match wanted.strip_suffix('*') {
        Some(start) => name.starts_with(start),
        None => name == wanted,
    }
}

/// What a visitor must agree to before the browser may load something. Hive only passes it on:
/// asking is up to your frontend, or to the plugin `Cookies` of `hive-extras`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Consent {
    /// The site needs it; no question asked.
    #[default]
    Necessary,
    Statistics,
    Marketing,
}

/// Data for something your frontend draws. Everyone can read it: no secrets.
#[derive(Debug, Clone, Serialize)]
pub struct Widget {
    pub(crate) consent: Consent,
    pub(crate) data: Value,
}

impl Widget {
    pub fn new(consent: Consent, data: Value) -> Self {
        Self { consent, data }
    }
}

/// One thing a plugin keeps about a person.
#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub(crate) what: String,
    pub(crate) data: Value,
}

impl Found {
    /// `Found::new("Newsletter", json!({ "email": email, "since": "2026-05-01" }))`
    pub fn new(what: impl Into<String>, data: Value) -> Self {
        Self {
            what: what.into(),
            data,
        }
    }
}

/// What the plugin store shows about a plugin.
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) about: String,
    pub(crate) group: String,
    pub(crate) icon: String,
    pub(crate) settings: Vec<Setting>,
    pub(crate) screen: Option<String>,
    pub(crate) can_try: bool,
}

impl PluginInfo {
    /// `key` is what its settings are saved under: never change it.
    pub fn new(key: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            about: String::new(),
            group: "Other".to_string(),
            icon: "plug".to_string(),
            settings: Vec::new(),
            screen: None,
            can_try: false,
        }
    }

    /// What it does, in one line.
    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = about.into();
        self
    }

    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = group.into();
        self
    }

    /// One of the names in `web/core/icons.json`.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn setting(mut self, setting: Setting) -> Self {
        self.settings.push(setting);
        self
    }

    /// It has a screen of its own with this name: a cell and a menu item while it is on.
    pub fn screen(mut self, label: impl Into<String>) -> Self {
        self.screen = Some(label.into());
        self
    }

    /// Show the button "Try it", for [`Plugin::try_out`].
    pub fn try_out(mut self) -> Self {
        self.can_try = true;
        self
    }
}

/// One thing to fill in for a plugin.
#[derive(Debug, Clone)]
pub struct Setting {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) help: String,
    pub(crate) kind: SettingKind,
    pub(crate) required: bool,
    pub(crate) default: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SettingKind {
    Text,
    Long,
    Secret,
    Switch,
    Choice(Vec<String>),
    Number { min: Option<f64>, max: Option<f64> },
    Date,
}

impl Setting {
    fn new(kind: SettingKind, key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            help: String::new(),
            kind,
            required: false,
            default: String::new(),
        }
    }

    /// One line.
    pub fn text(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::new(SettingKind::Text, key, label)
    }

    /// Several lines.
    pub fn long(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::new(SettingKind::Long, key, label)
    }

    /// A password or key. The panel only shows whether it is set, never what it is.
    pub fn secret(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::new(SettingKind::Secret, key, label)
    }

    /// Yes or no; read it with [`Settings::is_on`].
    pub fn switch(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::new(SettingKind::Switch, key, label)
    }

    /// One of a few; the first one unless [`Setting::default`] says otherwise.
    pub fn choice(
        key: impl Into<String>,
        label: impl Into<String>,
        choices: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let choices: Vec<String> = choices.into_iter().map(Into::into).collect();
        let first = choices.first().cloned().unwrap_or_default();
        Self::new(SettingKind::Choice(choices), key, label).default(first)
    }

    /// A number, with [`Setting::min`] and [`Setting::max`]. Read it with [`Settings::number`].
    pub fn number(key: impl Into<String>, label: impl Into<String>) -> Self {
        let kind = SettingKind::Number {
            min: None,
            max: None,
        };
        Self::new(kind, key, label)
    }

    /// A day, saved as `2026-12-29`.
    pub fn date(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::new(SettingKind::Date, key, label)
    }

    /// The lowest number that is fine.
    pub fn min(mut self, lowest: f64) -> Self {
        if let SettingKind::Number { min, .. } = &mut self.kind {
            *min = Some(lowest);
        }
        self
    }

    /// The highest number that is fine.
    pub fn max(mut self, highest: f64) -> Self {
        if let SettingKind::Number { max, .. } = &mut self.kind {
            *max = Some(highest);
        }
        self
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// The value as long as nobody saved another one. For a switch: `"true"`.
    pub fn default(mut self, value: impl Into<String>) -> Self {
        self.default = value.into();
        self
    }
}

/// What someone filled in for a plugin.
#[derive(Clone, Default, PartialEq)]
pub struct Settings(BTreeMap<String, String>);

impl Settings {
    #[cfg(any(feature = "uploads", all(test, feature = "sign-in")))]
    pub(crate) fn all(&self) -> &BTreeMap<String, String> {
        &self.0
    }

    /// The text of a setting, `""` if it is empty.
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map(String::as_str).unwrap_or_default()
    }

    /// Whether a switch is on.
    pub fn is_on(&self, key: &str) -> bool {
        self.get(key) == "true"
    }

    /// The value of a number, `None` if it is empty.
    pub fn number(&self, key: &str) -> Option<f64> {
        self.get(key).parse().ok()
    }
}

impl<K: Into<String>, V: Into<String>> FromIterator<(K, V)> for Settings {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(pairs: I) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
}

/// Only the names: there may be a secret in it.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// Collects tags for the `<head>` of a page.
///
/// Those that are necessary are put in the pages that Hive sends. The others only go to
/// `/_p/browser.json`, for your frontend to add once the visitor agrees.
#[derive(Debug, Default)]
pub struct Head {
    pub(crate) tags: Vec<Tag>,
    consent: Consent,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Tag {
    pub consent: Consent,
    pub name: &'static str,
    pub attributes: BTreeMap<&'static str, String>,
}

impl Head {
    /// The tags after this need this consent.
    pub fn needs(&mut self, consent: Consent) -> &mut Self {
        self.consent = consent;
        self
    }

    /// `<meta name="…" content="…">`
    pub fn meta(&mut self, name: &str, content: &str) -> &mut Self {
        self.tag("meta", &[("name", name), ("content", content)])
    }

    /// `<meta property="…" content="…">`, as in `og:image`.
    pub fn property(&mut self, name: &str, content: &str) -> &mut Self {
        self.tag("meta", &[("property", name), ("content", content)])
    }

    /// `<link rel="…" href="…">`
    pub fn link(&mut self, rel: &str, href: &str) -> &mut Self {
        self.tag("link", &[("rel", rel), ("href", href)])
    }

    /// `<link rel="alternate" hreflang="nl" href="…">`: the same page in another language.
    pub fn alternate(&mut self, language: &str, href: &str) -> &mut Self {
        let tag = [("rel", "alternate"), ("hreflang", language), ("href", href)];
        self.tag("link", &tag)
    }

    /// `<script src="…" async></script>`. Declare its host with [`Need::LoadsInBrowser`].
    pub fn script(&mut self, src: &str) -> &mut Self {
        self.tag("script", &[("src", src), ("async", "")])
    }

    /// The same with data that the script reads, such as `data-site`.
    ///
    /// # Panics
    /// When a name doesn't start with `data-`.
    pub fn script_with(&mut self, src: &str, data: &[(&'static str, &str)]) -> &mut Self {
        for (name, _) in data {
            assert!(name.starts_with("data-"), "`{name}` is no name for data");
        }
        let start = [("src", src), ("async", "")];
        self.tag("script", &[&start, data].concat())
    }

    fn tag(&mut self, name: &'static str, attributes: &[(&'static str, &str)]) -> &mut Self {
        let attributes = attributes.iter().map(|(k, v)| (*k, v.to_string()));
        self.tags.push(Tag {
            consent: self.consent,
            name,
            attributes: attributes.collect(),
        });
        self
    }
}

impl Tag {
    /// The address it loads something from, if it does.
    pub fn loads(&self) -> Option<&str> {
        let get = |name| self.attributes.get(name).map(String::as_str);
        match self.name {
            "script" => get("src"),
            "link" if !matches!(get("rel"), Some("canonical" | "alternate")) => get("href"),
            _ => None,
        }
    }

    pub fn to_html(&self) -> String {
        let attributes = self.attributes.iter();
        let attributes: String = attributes
            .map(|(name, value)| format!(" {name}=\"{}\"", escape(value)))
            .collect();
        let end = if self.name == "script" {
            "</script>"
        } else {
            ""
        };
        format!("<{}{attributes}>{end}", self.name)
    }
}

/// Whether an address is on this site itself or on one of these hosts, over https.
pub(crate) fn may_load(address: &str, hosts: &[String]) -> bool {
    if address.starts_with('/') {
        return !address.starts_with("//") && !address.starts_with("/\\");
    }
    let Some(rest) = address.strip_prefix("https://") else {
        return false;
    };
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let host = rest[..end].to_ascii_lowercase();
    hosts.iter().any(|allowed| match allowed.strip_prefix('*') {
        Some(end) => host.ends_with(end) && !host.contains('@'),
        None => host == *allowed,
    })
}

/// Safe to put in a policy: `widget.example.com`, `*.example.com` or with a port.
pub(crate) fn is_host(host: &str) -> bool {
    let name = host.strip_prefix("*.").unwrap_or(host);
    let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-.:".contains(c);
    name.contains('.') && !name.starts_with('.') && name.chars().all(fits)
}

pub(crate) fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A screen that every front can draw: texts, tables and pages of the plugin itself.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Screen {
    pub(crate) blocks: Vec<Block>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Block {
    Text {
        text: String,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        /// Shown instead of a table without rows.
        empty: String,
    },
    /// Not for plugins that people upload: those have no pages.
    #[serde(skip_deserializing)]
    Page {
        url: String,
        label: String,
    },
}

impl Screen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.blocks.push(Block::Text { text: text.into() });
        self
    }

    /// A table, or `empty` if there are no rows.
    pub fn table(
        mut self,
        columns: impl IntoIterator<Item = impl Into<String>>,
        rows: Vec<Vec<String>>,
        empty: impl Into<String>,
    ) -> Self {
        self.blocks.push(Block::Table {
            columns: columns.into_iter().map(Into::into).collect(),
            rows,
            empty: empty.into(),
        });
        self
    }

    /// A page of the plugin itself, for what a text or a table can't do. [`Plugin::on_panel`]
    /// answers it. `label` says what it is to people who can't see it.
    pub fn page(mut self, path: impl Into<String>, label: impl Into<String>) -> Self {
        self.blocks.push(Block::Page {
            url: path.into(),
            label: label.into(),
        });
        self
    }
}
