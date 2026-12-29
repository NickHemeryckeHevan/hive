//! Write a plugin that people upload in the admin panel of a [Hive](https://docs.rs/hive) app.
//!
//! The plugin is one `.wasm` file. It runs in a sandbox: it has no files, no network and no
//! database of its own, and it can only do what `plugin.json` asks for and an administrator said
//! yes to. Everything it can do is a function of [`App`].
//!
//! ```
//! use hive_plugin::{App, Pretend, Plugin, Result, Value, json};
//!
//! #[derive(Default)]
//! struct Counter;
//!
//! impl Plugin for Counter {
//!     fn event(&self, app: &App, _name: &str, _data: &Value) -> Result<()> {
//!         app.add("orders", 1.0)?;
//!         Ok(())
//!     }
//! }
//!
//! // In your own crate: hive_plugin::export!(Counter, "plugin.json");
//!
//! let app = Pretend::new();
//! Counter.event(&app, "order.created", &json!({})).unwrap();
//! assert_eq!(app.get("orders").unwrap(), json!(1.0));
//! ```
//!
//! Every call starts afresh: what is in a `static` or in the plugin itself is gone the next time.
//! Use [`App::set`] for what should stay.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
pub use serde_json::{self, Value, json};

mod pretend;
pub use pretend::{Pretend, Sent};

/// What goes wrong, in words for the people who use the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Error(pub String);

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<&str> for Error {
    fn from(text: &str) -> Self {
        Self(text.to_string())
    }
}

impl From<String> for Error {
    fn from(text: String) -> Self {
        Self(text)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self(error.to_string())
    }
}

/// What a plugin does. Only write the functions for what is in its `plugin.json`.
pub trait Plugin {
    /// Something happened in the app: one of `events`.
    fn event(&self, app: &App, name: &str, data: &Value) -> Result<()> {
        let _ = (app, name, data);
        Err("This plugin does nothing with events.".into())
    }

    /// Someone asks one of `routes`. Those are open to everyone: check what comes in.
    fn route(&self, app: &App, request: &Request) -> Result<Page> {
        let _ = (app, request);
        Err("This plugin has no addresses.".into())
    }

    /// It is time for one of `jobs`. The answer is shown in the panel: "3 reviews fetched."
    fn job(&self, app: &App, key: &str) -> Result<String> {
        let _ = (app, key);
        Err("This plugin has no jobs.".into())
    }

    /// The button "Try it", if `try_out` is `true`. The answer is shown.
    fn try_out(&self, app: &App) -> Result<String> {
        let _ = app;
        Err("This plugin can't be tried.".into())
    }

    /// Its own screen in the panel, if it has a name in `screen`.
    fn screen(&self, app: &App) -> Result<Screen> {
        let _ = app;
        Err("This plugin has no screen.".into())
    }
}

/// A request to one of the addresses of the plugin.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Request {
    /// `GET` or `POST`.
    pub method: String,
    /// As in `plugin.json`.
    pub path: String,
    #[serde(default)]
    pub query: Vec<(String, String)>,
    /// Only those that `plugin.json` names.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// The content type of the body.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub body: String,
}

impl Request {
    /// A value in the address: `?page=2`.
    pub fn arg(&self, name: &str) -> Option<&str> {
        let mut all = self.query.iter();
        all.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_str(&self.body)?)
    }
}

/// The answer to a [`Request`]. Scripts in a page don't run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page {
    pub status: u16,
    pub kind: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keep_seconds: Option<u32>,
}

impl Page {
    fn new(kind: &str, body: String) -> Self {
        Self {
            status: 200,
            kind: kind.to_string(),
            body,
            to: None,
            keep_seconds: None,
        }
    }

    pub fn text(body: impl Into<String>) -> Self {
        Self::new("text/plain; charset=utf-8", body.into())
    }

    /// Pass texts from others through [`escape`] first.
    pub fn html(body: impl Into<String>) -> Self {
        Self::new("text/html; charset=utf-8", body.into())
    }

    pub fn json(body: &impl Serialize) -> Result<Self> {
        Ok(Self::new("application/json", serde_json::to_string(body)?))
    }

    /// Send the visitor to another page of this site: `/thanks`.
    pub fn go_to(path: impl Into<String>) -> Self {
        let mut page = Self::text("");
        page.to = Some(path.into());
        page
    }

    pub fn status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// How long browsers may keep it. Otherwise they ask again each time.
    pub fn keep_seconds(mut self, seconds: u32) -> Self {
        self.keep_seconds = Some(seconds);
        self
    }
}

/// A text that is safe inside HTML.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Texts and tables for a screen in the panel. They are shown as they are, never as HTML.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Screen(Vec<Value>);

impl Screen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.0.push(json!({ "kind": "text", "text": text.into() }));
        self
    }

    /// A table, or `empty` if there are no rows.
    pub fn table(mut self, columns: &[&str], rows: Vec<Vec<String>>, empty: &str) -> Self {
        let table = json!({ "kind": "table", "columns": columns, "rows": rows, "empty": empty });
        self.0.push(table);
        self
    }
}

/// A request to another server.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fetch {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Fetch {
    fn new(method: &str, url: impl Into<String>) -> Self {
        Self {
            method: method.to_string(),
            url: url.into(),
            headers: Vec::new(),
            body: String::new(),
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url)
    }

    pub fn post(url: impl Into<String>) -> Self {
        Self::new("POST", url)
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn json(self, body: &impl Serialize) -> Result<Self> {
        let mut fetch = self.header("content-type", "application/json");
        fetch.body = serde_json::to_string(body)?;
        Ok(fetch)
    }
}

/// What the other server answered, whatever its status is.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Answer {
    pub status: u16,
    /// With names in lowercase.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
}

impl Answer {
    /// It went well; anything but a 2xx is an error.
    pub fn good(self) -> Result<Self> {
        match self.status {
            200..300 => Ok(self),
            status => Err(Error(format!("The other server answered {status}."))),
        }
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_str(&self.body)?)
    }
}

/// How a question gets to the app. In a test that is a [`Pretend`] one.
pub(crate) trait Door {
    fn ask(&self, question: Value) -> Result<Value, String>;
}

/// The app this plugin is in.
pub struct App {
    now: String,
    seconds: u64,
    settings: BTreeMap<String, String>,
    door: Box<dyn Door>,
}

impl App {
    fn ask(&self, question: Value) -> Result<Value> {
        self.door.ask(question).map_err(Error)
    }

    /// The time, in UTC: `2026-12-29T14:05:00Z`.
    pub fn now(&self) -> &str {
        &self.now
    }

    /// The same time, in seconds since 1970.
    pub fn seconds(&self) -> u64 {
        self.seconds
    }

    /// What someone filled in, or an empty text.
    pub fn setting(&self, key: &str) -> &str {
        self.settings.get(key).map(String::as_str).unwrap_or("")
    }

    pub fn is_on(&self, key: &str) -> bool {
        self.setting(key) == "true"
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.setting(key).parse().ok()
    }

    /// What was kept under this name, or `null`.
    pub fn get(&self, name: &str) -> Result<Value> {
        self.ask(json!({ "do": "get", "name": name }))
    }

    /// Keep something. `null` removes it.
    ///
    /// Two calls can run at the same time. Use [`App::add`] to count.
    pub fn set(&self, name: &str, value: impl Serialize) -> Result<()> {
        let value = serde_json::to_value(value)?;
        let question = json!({ "do": "set", "name": name, "value": value });
        self.ask(question).map(drop)
    }

    /// Add to a number and give the new one, also when several calls run at the same time.
    pub fn add(&self, name: &str, by: f64) -> Result<f64> {
        let now = self.ask(json!({ "do": "add", "name": name, "by": by }))?;
        Ok(now.as_f64().unwrap_or_default())
    }

    /// The names of what is kept that start with this.
    pub fn names(&self, start: &str) -> Result<Vec<String>> {
        let names = self.ask(json!({ "do": "names", "start": start }))?;
        Ok(serde_json::from_value(names)?)
    }

    /// Send a request to one of `hosts` in `plugin.json`.
    pub fn fetch(&self, fetch: &Fetch) -> Result<Answer> {
        let mut question = serde_json::to_value(fetch)?;
        question["do"] = json!("fetch");
        Ok(serde_json::from_value(self.ask(question)?)?)
    }

    /// Tell the app and other plugins that something happened: one of `sends` in `plugin.json`.
    pub fn emit(&self, name: &str, data: impl Serialize) -> Result<()> {
        let data = serde_json::to_value(data)?;
        let question = json!({ "do": "emit", "name": name, "data": data });
        self.ask(question).map(drop)
    }

    /// 64 characters that nobody can guess.
    pub fn random(&self) -> Result<String> {
        let text = self.ask(json!({ "do": "random" }))?;
        Ok(serde_json::from_value(text)?)
    }

    /// A line in the log of the server. No secrets, and nothing about people.
    pub fn log(&self, text: &str) {
        let _ = self.ask(json!({ "do": "log", "text": text }));
    }
}

/// Make the plugin a file that can be uploaded. The second one is the path of its description,
/// from the folder with `Cargo.toml`.
#[macro_export]
macro_rules! export {
    ($plugin:ty, $about:literal) => {
        /// Hive reads this without running anything of the plugin.
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            const ABOUT: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $about));
            #[used]
            #[unsafe(link_section = "hive-plugin")]
            static SECTION: [u8; ABOUT.len()] =
                *include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $about));

            #[unsafe(no_mangle)]
            extern "C" fn hive_call(length: usize) {
                $crate::inside::run(&<$plugin as ::std::default::Default>::default(), length);
            }
        };
    };
}

/// The side of the sandbox, for [`export!`].
#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub mod inside {
    use super::*;

    #[link(wasm_import_module = "hive")]
    unsafe extern "C" {
        #[link_name = "ask"]
        safe fn hive_ask(at: *const u8, length: usize) -> usize;
        #[link_name = "read"]
        fn hive_read(at: *mut u8);
        #[link_name = "answer"]
        safe fn hive_answer(at: *const u8, length: usize);
    }

    fn read(length: usize) -> Vec<u8> {
        let mut text = vec![0; length];
        // SAFETY: Hive writes exactly as many bytes as it said, which is `length`.
        unsafe { hive_read(text.as_mut_ptr()) };
        text
    }

    struct Outside;

    impl Door for Outside {
        fn ask(&self, question: Value) -> Result<Value, String> {
            let question = question.to_string();
            let answer = read(hive_ask(question.as_ptr(), question.len()));
            #[derive(Deserialize)]
            #[serde(rename_all = "lowercase")]
            enum Said {
                Ok(Value),
                Error(String),
            }
            match serde_json::from_slice(&answer) {
                Ok(Said::Ok(value)) => Ok(value),
                Ok(Said::Error(why)) => Err(why),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    #[derive(Deserialize)]
    struct What {
        now: String,
        seconds: u64,
        settings: BTreeMap<String, String>,
        #[serde(flatten)]
        call: Call,
    }

    #[derive(Deserialize)]
    #[serde(tag = "call", content = "with", rename_all = "lowercase")]
    enum Call {
        Event { name: String, data: Value },
        Route(Request),
        Job { key: String },
        Try,
        Screen,
    }

    fn call(plugin: &impl Plugin, what: &[u8]) -> Result<Value> {
        let What {
            now,
            seconds,
            settings,
            call,
        } = serde_json::from_slice(what)?;
        let app = App {
            now,
            seconds,
            settings,
            door: Box::new(Outside),
        };
        Ok(match call {
            Call::Event { name, data } => json!(plugin.event(&app, &name, &data)?),
            Call::Route(request) => json!(plugin.route(&app, &request)?),
            Call::Job { key } => json!(plugin.job(&app, &key)?),
            Call::Try => json!(plugin.try_out(&app)?),
            Call::Screen => json!(plugin.screen(&app)?),
        })
    }

    pub fn run(plugin: &impl Plugin, length: usize) {
        // Otherwise nobody sees why it crashed.
        std::panic::set_hook(Box::new(|info| {
            let line = json!({ "do": "log", "text": info.to_string() });
            let _ = Outside.ask(line);
        }));
        let answer = match call(plugin, &read(length)) {
            Ok(value) => json!({ "ok": value }),
            Err(Error(why)) => json!({ "error": why }),
        };
        let answer = answer.to_string();
        hive_answer(answer.as_ptr(), answer.len());
    }
}
