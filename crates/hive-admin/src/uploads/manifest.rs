//! What an uploaded plugin says about itself. It stands in the file as text, so reading it runs
//! nothing of the plugin.

use std::collections::HashSet;
use std::time::Duration;

use hive_core::Method;
use serde::{Deserialize, Serialize};

use crate::cells;
use crate::plugin::{Event, Job, Need, PluginInfo, Route, Setting, is_host};
use crate::time;

/// The version of the agreement between Hive and plugins.
const HIVE: u32 = 1;
/// The least time between two runs of a job.
const SHORTEST: u64 = 60;
/// Of each kind of thing in the list, so nobody has to read through hundreds of lines.
const MOST: usize = 30;

/// `plugin.json`. A name that is not known here is refused: it may ask for something that this
/// version of Hive would not show.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub hive: u32,
    pub key: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub about: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub settings: Vec<SettingLine>,
    /// Hosts it sends requests to: `api.example.com`, `*.example.com`, or `setting:url` for the
    /// address in that setting.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Events it wants to hear: `order.created`, `order.*` or `*`.
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub sends: Vec<EventLine>,
    #[serde(default)]
    pub jobs: Vec<JobLine>,
    #[serde(default)]
    pub routes: Vec<RouteLine>,
    /// The name of its own screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    /// It has a button "Try it".
    #[serde(default)]
    pub try_out: bool,
    #[serde(default)]
    pub costs_money: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingLine {
    pub key: String,
    pub label: String,
    pub kind: SettingWord,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SettingWord {
    Text,
    Long,
    Secret,
    Switch,
    Choice,
    Number,
    Date,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventLine {
    pub name: String,
    #[serde(default)]
    pub about: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobLine {
    pub key: String,
    pub label: String,
    /// In seconds.
    pub every: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteLine {
    pub method: RouteMethod,
    pub path: String,
    /// Headers of the request it wants to read, such as the signature of a webhook.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_minute: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum RouteMethod {
    Get,
    Post,
}

impl RouteMethod {
    pub fn method(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
        }
    }
}

/// Headers with a password or a session in them, which no plugin gets.
const PRIVATE: &[&str] = &["cookie", "authorization", "proxy-authorization"];

impl Manifest {
    pub fn read(text: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Version {
            hive: u32,
        }
        // First only this: a newer plugin can have names that are not known here.
        if let Ok(Version { hive }) = serde_json::from_slice(text)
            && hive != HIVE
        {
            return Err(format!(
                "It was made for version {hive} of plugins; this app has version {HIVE}."
            ));
        }
        let read: Self = serde_json::from_slice(text)
            .map_err(|e| format!("Its description (plugin.json) can't be read: {e}."))?;
        read.check()?;
        Ok(read)
    }

    /// What nobody should have to read on the screen where they say yes.
    fn check(&self) -> Result<(), String> {
        let key = |what: &str, key: &str| match is_word(key) {
            true => Ok(()),
            false => Err(format!("{what} can't have the key `{}`.", shown(key))),
        };
        let line = |what: &str, text: &str, most: usize| match text.trim().is_empty() {
            true => Err(format!("It has no {what}.")),
            false => fits(what, text, most),
        };
        key("A plugin", &self.key)?;
        line("name", &self.name, 60)?;
        line("version", &self.version, 20)?;
        fits("description", &self.about, 300)?;
        fits("group", self.group.as_deref().unwrap_or_default(), 30)?;
        if let Some(icon) = &self.icon
            && !cells::icons().contains_key(icon)
        {
            return Err(format!("There is no icon `{}`.", shown(icon)));
        }
        if let Some(screen) = &self.screen {
            line("name for its screen", screen, 40)?;
        }
        let counts = [
            self.settings.len(),
            self.hosts.len(),
            self.events.len(),
            self.sends.len(),
            self.jobs.len(),
            self.routes.len(),
        ];
        if counts.iter().any(|count| *count > MOST) {
            return Err(format!("It asks for more than {MOST} things of one kind."));
        }
        for setting in &self.settings {
            key("A setting", &setting.key)?;
            line("label for a setting", &setting.label, 80)?;
            fits("help", &setting.help, 300)?;
            for choice in &setting.choices {
                line("text for a choice", choice, 80)?;
            }
            let needs_choices = setting.kind == SettingWord::Choice;
            if needs_choices == setting.choices.is_empty() {
                return Err(format!(
                    "Setting `{}` must have choices, or be of another kind.",
                    setting.key
                ));
            }
        }
        unique("setting", self.settings.iter().map(|s| s.key.as_str()))?;
        for host in &self.hosts {
            let known = match host.strip_prefix("setting:") {
                Some(key) => {
                    let mut all = self.settings.iter();
                    all.any(|s| s.key == key && s.kind == SettingWord::Text)
                }
                // `*.com` would be everything.
                None => is_host(host) && (!host.starts_with("*.") || host.matches('.').count() > 1),
            };
            if !known {
                return Err(format!("`{}` is not a host.", shown(host)));
            }
        }
        for event in &self.events {
            let name = event.strip_suffix('*').unwrap_or(event);
            if event.is_empty() || !is_event(name) {
                return Err(format!("`{}` is not an event.", shown(event)));
            }
        }
        for event in &self.sends {
            // Otherwise it could say that someone paid.
            let own = event.name.strip_prefix(&self.key);
            if !own.is_some_and(|rest| rest.len() > 1 && rest.starts_with('.') && is_event(rest)) {
                let start = &self.key;
                return Err(format!(
                    "The event `{}` must start with `{start}.`",
                    shown(&event.name)
                ));
            }
            fits("description of an event", &event.about, 120)?;
        }
        for job in &self.jobs {
            key("A job", &job.key)?;
            line("label for a job", &job.label, 80)?;
            if job.every < SHORTEST {
                return Err(format!(
                    "The job `{}` wants to run more than once a minute.",
                    job.key
                ));
            }
        }
        unique("job", self.jobs.iter().map(|j| j.key.as_str()))?;
        for route in &self.routes {
            if !is_path(&route.path) {
                return Err(format!("`{}` can't be an address.", shown(&route.path)));
            }
            for header in &route.headers {
                if !is_header(header) || PRIVATE.contains(&header.as_str()) {
                    return Err(format!("It can't read the header `{}`.", shown(header)));
                }
            }
        }
        let routes: Vec<String> = self.routes.iter().map(|r| self.address(r)).collect();
        unique("address", routes.iter().map(String::as_str))
    }

    fn address(&self, route: &RouteLine) -> String {
        format!("{} /_p/{}/{}", route.method.method(), self.key, route.path)
    }

    pub fn info(&self) -> PluginInfo {
        let info = PluginInfo::new(&self.key, &self.name)
            .about(&self.about)
            .group(self.group.as_deref().unwrap_or("Uploaded"))
            .icon(self.icon.as_deref().unwrap_or("plug"));
        let info = self.settings.iter().fold(info, |info, line| {
            let (key, label) = (&line.key, &line.label);
            let mut setting = match line.kind {
                SettingWord::Text => Setting::text(key, label),
                SettingWord::Long => Setting::long(key, label),
                SettingWord::Secret => Setting::secret(key, label),
                SettingWord::Switch => Setting::switch(key, label),
                SettingWord::Choice => Setting::choice(key, label, &line.choices),
                SettingWord::Number => Setting::number(key, label),
                SettingWord::Date => Setting::date(key, label),
            };
            if let Some(min) = line.min {
                setting = setting.min(min);
            }
            if let Some(max) = line.max {
                setting = setting.max(max);
            }
            if let Some(default) = &line.default {
                setting = setting.default(default);
            }
            if line.required {
                setting = setting.required();
            }
            info.setting(setting.help(&line.help))
        });
        let info = match &self.screen {
            Some(label) => info.screen(label),
            None => info,
        };
        match self.try_out {
            true => info.try_out(),
            false => info,
        }
    }

    /// What it asks for, a line for each thing, so a new version shows exactly what is new.
    pub fn needs(&self) -> Vec<Need> {
        let mut needs = Vec::new();
        // What it hears and what visitors send can always be about people, whatever it says.
        if !self.events.is_empty() || !self.routes.is_empty() {
            needs.push(Need::ReadsPeople);
        }
        if self.costs_money {
            needs.push(Need::CostsMoney);
        }
        for host in &self.hosts {
            needs.push(Need::SendsTo(match host.strip_prefix("setting:") {
                Some(key) => {
                    let label = self.settings.iter().find(|s| s.key == key);
                    let label = label.map(|s| s.label.as_str()).unwrap_or_default();
                    format!("the address you fill in at “{label}”")
                }
                None => host.clone(),
            }));
        }
        let mut other = |sentence: String| needs.push(Need::Other(sentence));
        for event in &self.events {
            other(match event.as_str() {
                "*" => "Hears everything that happens (all events).".to_string(),
                one => format!("Hears it when this happens: {one}."),
            });
        }
        for event in &self.sends {
            other(format!("Tells other plugins: {}.", event.name));
        }
        for job in &self.jobs {
            other(format!(
                "Works by itself {}: {}.",
                time::every(job.every),
                job.label.trim_end_matches('.')
            ));
        }
        for route in &self.routes {
            let reads = match route.headers.is_empty() {
                true => String::new(),
                false => format!(", and reads {}", route.headers.join(", ")),
            };
            other(format!(
                "Answers everyone at {}{reads}.",
                self.address(route)
            ));
        }
        needs
    }

    pub fn events(&self) -> Vec<Event> {
        let sends = self.sends.iter();
        sends.map(|e| Event::new(&e.name, &e.about)).collect()
    }

    pub fn jobs(&self) -> Vec<Job> {
        let jobs = self.jobs.iter();
        jobs.map(|j| Job::every(Duration::from_secs(j.every), &j.key, &j.label))
            .collect()
    }

    pub fn routes(&self) -> Vec<Route> {
        let routes = self.routes.iter().map(|line| {
            let route = match line.method {
                RouteMethod::Get => Route::get(&line.path),
                RouteMethod::Post => Route::post(&line.path),
            };
            route.per_minute(line.per_minute.unwrap_or(60))
        });
        routes.collect()
    }
}

/// Part of a message about a text that is wrong, so without anything odd in it.
fn shown(text: &str) -> String {
    let clean = text.chars().filter(|c| c.is_ascii_graphic() && *c != '`');
    clean.take(60).collect()
}

fn unique<'a>(what: &str, all: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for one in all {
        if !seen.insert(one) {
            return Err(format!("It has the {what} `{}` twice.", shown(one)));
        }
    }
    Ok(())
}

fn is_word(key: &str) -> bool {
    let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_".contains(c);
    let starts = key.starts_with(|c: char| c.is_ascii_lowercase());
    starts && key.len() <= 40 && key.chars().all(fits)
}

fn is_event(name: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
    name.len() <= 80 && name.chars().all(fits)
}

fn is_header(name: &str) -> bool {
    let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !name.is_empty() && name.len() <= 60 && name.chars().all(fits)
}

fn is_path(path: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    let edges = path.starts_with('/') || path.ends_with('/') || path.contains("//");
    let size = (1..=100).contains(&path.len());
    size && !edges && !path.contains("..") && path.chars().all(fits)
}

/// Texts that people read: not too long, and without what turns text around or hides it.
fn fits(what: &str, text: &str, most: usize) -> Result<(), String> {
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    if text.chars().count() > most {
        return Err(format!("Its {what} is longer than {most} characters."));
    }
    match text.chars().any(odd) {
        true => Err(format!("There are hidden characters in its {what}.")),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn with(more: Value) -> Result<Manifest, String> {
        let mut all = json!({ "hive": 1, "key": "stock", "name": "Stock", "version": "1.0" });
        for (key, value) in more.as_object().unwrap() {
            all[key] = value.clone();
        }
        Manifest::read(all.to_string().as_bytes())
    }

    #[test]
    fn what_it_asks_in_words() {
        let read = with(json!({
            "settings": [{ "key": "url", "label": "Address", "kind": "text" }],
            "hosts": ["api.example.com", "*.example.org", "setting:url"],
            "events": ["order.*", "*"],
            "sends": [{ "name": "stock.low", "about": "Almost gone" }],
            "jobs": [{ "key": "look", "label": "Look at the stock", "every": 3600 }],
            "routes": [{ "method": "POST", "path": "in", "headers": ["x-signature"] }],
        }));
        let needs = read.unwrap().needs();
        let words: Vec<String> = needs.iter().map(Need::in_words).collect();
        assert_eq!(
            words,
            [
                "Sees data about people.",
                "Sends data to api.example.com.",
                "Sends data to *.example.org.",
                "Sends data to the address you fill in at “Address”.",
                "Hears it when this happens: order.*.",
                "Hears everything that happens (all events).",
                "Tells other plugins: stock.low.",
                "Works by itself every hour: Look at the stock.",
                "Answers everyone at POST /_p/stock/in, and reads x-signature.",
            ]
        );
        assert!(with(json!({})).unwrap().needs().is_empty());
    }

    #[test]
    fn what_is_refused() {
        let setting = |kind: &str| json!([{ "key": "a", "label": "A", "kind": kind }]);
        let route = |path: &str| json!([{ "method": "GET", "path": path }]);
        for no in [
            json!({ "hive": 2 }),
            json!({ "key": "../x" }),
            json!({ "key": "" }),
            json!({ "name": " " }),
            json!({ "name": "Safe\u{202e}efas" }),
            json!({ "name": "a\nb" }),
            json!({ "about": "x".repeat(301) }),
            json!({ "icon": "skull" }),
            json!({ "reads_files": true }),
            json!({ "hosts": ["*"] }),
            json!({ "hosts": ["*.com"] }),
            json!({ "hosts": ["example.com/x"] }),
            json!({ "hosts": ["https://example.com"] }),
            json!({ "hosts": ["setting:url"] }),
            json!({ "hosts": ["setting:a"], "settings": setting("secret") }),
            json!({ "settings": setting("choice") }),
            json!({ "settings": setting("file") }),
            json!({ "events": ["order created"] }),
            json!({ "events": vec!["a"; MOST + 1] }),
            json!({ "sends": [{ "name": "order.paid" }] }),
            json!({ "sends": [{ "name": "stock" }] }),
            json!({ "sends": [{ "name": "stocks.low" }] }),
            json!({ "jobs": [{ "key": "a", "label": "A", "every": 5 }] }),
            json!({ "routes": route("/x") }),
            json!({ "routes": route("a/../b") }),
            json!({ "routes": route("") }),
            json!({ "routes": [{ "method": "GET", "path": "x", "headers": ["cookie"] }] }),
            json!({ "routes": [{ "method": "DELETE", "path": "x" }] }),
            json!({ "routes": [{ "method": "GET", "path": "x" }, { "method": "GET", "path": "x" }] }),
        ] {
            assert!(with(no.clone()).is_err(), "{no}");
        }
        assert!(Manifest::read(b"{").is_err());
        let newer = with(json!({ "hive": 2, "reads_files": true }));
        assert!(newer.unwrap_err().contains("version 2"), "says why");
    }
}
