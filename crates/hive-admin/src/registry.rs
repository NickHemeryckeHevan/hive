//! All plugins of the app: which ones are on, what they do, and when.

use std::any::Any;
use std::collections::{BTreeMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use hive_core::{BoxFuture, HttpError, Reply, Request, Response, abort};
use serde_json::Value;

use crate::journal::Journal;
use crate::plugin::{
    Ctx, Event, Found, Head, Health, Job, Need, Plugin, PluginInfo, Route, Screen, Setting,
    SettingKind, Settings, Tag, Widget, Wrong, may_load,
};
#[cfg(feature = "sign-in")]
use crate::plugin_store::SignedIn;
use crate::plugin_store::{AnyStore, PluginChange, PluginData, PluginState, PluginVersion};
use crate::plugins::Undo;
#[cfg(feature = "sign-in")]
use crate::plugins::sign_in::{self, Door, SignIn};
use crate::time;

/// How many earlier settings of a plugin are kept, and how many lines of the list of changes.
const VERSIONS: usize = 10;
const CHANGES: usize = 500;

type Work<'a, T> = BoxFuture<'a, Result<T, HttpError>>;

/// The parts of a [`Plugin`] that wait for something, without its type.
pub(crate) trait AnyPlugin: Send + Sync {
    fn missing(&self) -> Option<String>;
    fn check(&self, settings: &Settings) -> Result<(), Wrong>;
    fn head(&self, settings: &Settings, head: &mut Head);
    fn page_head(&self, settings: &Settings, path: &str, head: &mut Head);
    fn widget(&self, settings: &Settings) -> Option<Widget>;
    fn health(&self, settings: &Settings) -> Health;
    fn try_out<'a>(&'a self, ctx: &'a Ctx) -> Work<'a, String>;
    fn on_request<'a>(&'a self, ctx: &'a Ctx) -> Work<'a, Option<Response>>;
    fn on_route<'a>(&'a self, ctx: &'a Ctx, path: &'a str, req: Request) -> BoxFuture<'a, Reply>;
    fn run_job<'a>(&'a self, ctx: &'a Ctx, key: &'a str) -> Work<'a, String>;
    fn on_event<'a>(&'a self, ctx: &'a Ctx, name: &'a str, data: &'a Value) -> Work<'a, ()>;
    fn screen<'a>(&'a self, ctx: &'a Ctx) -> Work<'a, Screen>;
    fn on_panel<'a>(&'a self, ctx: &'a Ctx, path: &'a str, req: Request) -> BoxFuture<'a, Reply>;
    fn find_person<'a>(&'a self, ctx: &'a Ctx, email: &'a str) -> Work<'a, Vec<Found>>;
    fn erase_person<'a>(&'a self, ctx: &'a Ctx, email: &'a str) -> Work<'a, usize>;
}

impl<P: Plugin> AnyPlugin for P {
    fn missing(&self) -> Option<String> {
        Plugin::missing(self)
    }
    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        Plugin::check(self, settings)
    }
    fn head(&self, settings: &Settings, head: &mut Head) {
        Plugin::head(self, settings, head);
    }
    fn page_head(&self, settings: &Settings, path: &str, head: &mut Head) {
        Plugin::page_head(self, settings, path, head);
    }
    fn widget(&self, settings: &Settings) -> Option<Widget> {
        Plugin::widget(self, settings)
    }
    fn health(&self, settings: &Settings) -> Health {
        Plugin::health(self, settings)
    }
    fn try_out<'a>(&'a self, ctx: &'a Ctx) -> Work<'a, String> {
        Box::pin(Plugin::try_out(self, ctx))
    }
    fn on_request<'a>(&'a self, ctx: &'a Ctx) -> Work<'a, Option<Response>> {
        Box::pin(Plugin::on_request(self, ctx))
    }
    fn on_route<'a>(&'a self, ctx: &'a Ctx, path: &'a str, req: Request) -> BoxFuture<'a, Reply> {
        Box::pin(Plugin::on_route(self, ctx, path, req))
    }
    fn run_job<'a>(&'a self, ctx: &'a Ctx, key: &'a str) -> Work<'a, String> {
        Box::pin(Plugin::run_job(self, ctx, key))
    }
    fn on_event<'a>(&'a self, ctx: &'a Ctx, name: &'a str, data: &'a Value) -> Work<'a, ()> {
        Box::pin(Plugin::on_event(self, ctx, name, data))
    }
    fn screen<'a>(&'a self, ctx: &'a Ctx) -> Work<'a, Screen> {
        Box::pin(Plugin::screen(self, ctx))
    }
    fn on_panel<'a>(&'a self, ctx: &'a Ctx, path: &'a str, req: Request) -> BoxFuture<'a, Reply> {
        Box::pin(Plugin::on_panel(self, ctx, path, req))
    }
    fn find_person<'a>(&'a self, ctx: &'a Ctx, email: &'a str) -> Work<'a, Vec<Found>> {
        Box::pin(Plugin::find_person(self, ctx, email))
    }
    fn erase_person<'a>(&'a self, ctx: &'a Ctx, email: &'a str) -> Work<'a, usize> {
        Box::pin(Plugin::erase_person(self, ctx, email))
    }
}

pub(crate) struct Entry {
    pub info: PluginInfo,
    pub plugin: Arc<dyn AnyPlugin>,
    pub needs: Vec<Need>,
    /// Hosts that browsers may load from while it is on.
    pub hosts: Vec<String>,
    pub routes: Vec<Route>,
    pub events: Vec<Event>,
    pub jobs: Vec<Task>,
    /// It is not part of the app.
    pub uploaded: bool,
    pub built_in: BuiltIn,
}

/// Plugins of Hive that the panel itself works with.
pub(crate) enum BuiltIn {
    No,
    Undo(Arc<Journal>),
    #[cfg(feature = "sign-in")]
    SignIn(Arc<Door>),
}

impl BuiltIn {
    /// By its type and not by its key, which any plugin can choose.
    fn of(plugin: &dyn Any) -> Self {
        if let Some(undo) = plugin.downcast_ref::<Undo>() {
            return Self::Undo(Arc::clone(&undo.journal));
        }
        #[cfg(feature = "sign-in")]
        if let Some(sign_in) = plugin.downcast_ref::<SignIn>() {
            return Self::SignIn(Arc::clone(&sign_in.door));
        }
        Self::No
    }
}

/// A job, and how it is doing.
pub(crate) struct Task {
    pub job: Job,
    running: AtomicBool,
    /// When it runs again; `None` while its plugin is off.
    next: Mutex<Option<Instant>>,
    last: Mutex<Option<Run>>,
}

/// How a job went.
#[derive(Clone)]
pub(crate) struct Run {
    pub at: u64,
    pub ok: bool,
    pub said: String,
}

impl Task {
    fn new(job: Job) -> Self {
        Self {
            job,
            running: AtomicBool::new(false),
            next: Mutex::default(),
            last: Mutex::default(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn last(&self) -> Option<Run> {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.clone()
    }

    /// Whether it is time to run; if so the next time is set. `order` keeps the first runs of
    /// different jobs a few seconds apart.
    fn is_due(&self, now: Instant, order: usize) -> bool {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        match *next {
            Some(at) if at <= now => {
                *next = Some(now + self.job.every);
                true
            }
            Some(_) => false,
            None => {
                let first = Duration::from_secs(5 + 3 * order as u64);
                *next = Some(now + first.min(self.job.every));
                false
            }
        }
    }

    fn rest(&self) {
        *self.next.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Run it, unless it runs already: then nothing happens and this is `None`.
    pub async fn run(&self, plugin: &Active, ctx: &Ctx) -> Option<Run> {
        if self.running.swap(true, Ordering::AcqRel) {
            return None;
        }
        // Also when this is dropped halfway.
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _done = Done(&self.running);
        let mut said = String::new();
        let work = async {
            said = plugin.plugin.run_job(ctx, &self.job.key).await?;
            Ok::<_, HttpError>(())
        };
        // `attempt` turns a panic into an error.
        let ended = tokio::time::timeout(self.job.limit, ctx.admin.app.attempt(work)).await;
        let limit = self.job.limit.as_secs();
        let ended = ended.unwrap_or_else(|_| {
            let why = format!("stopped: it took longer than {limit} seconds");
            Err(HttpError::internal(why))
        });
        let (ok, said) = match ended {
            Ok(()) => (true, said),
            Err(err) => {
                let why = reason(&err).to_string();
                tracing::warn!("plugin {}, job {}: {why}", plugin.key, self.job.key);
                (false, why)
            }
        };
        let run = Run {
            at: time::now(),
            ok,
            said,
        };
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(run.clone());
        Some(run)
    }
}

/// What went wrong, for people who set up the app.
pub(crate) fn reason(err: &HttpError) -> &str {
    err.detail().unwrap_or(&err.message)
}

/// A plugin that is on and can work, with its settings and what follows from them.
#[derive(Clone)]
pub(crate) struct Active {
    pub entry: Arc<Entry>,
    pub key: String,
    pub plugin: Arc<dyn AnyPlugin>,
    pub settings: Arc<Settings>,
    pub tags: Arc<Vec<Tag>>,
    pub widget: Option<Widget>,
}

impl Active {
    /// The tags for one page.
    pub fn page_tags(&self, path: &str) -> Vec<Tag> {
        let fill = |head: &mut Head| self.plugin.page_head(&self.settings, path, head);
        self.entry.tags(fill)
    }
}

pub(crate) struct Registry {
    /// Those of the app itself, and then those that people uploaded.
    pub(crate) entries: RwLock<Arc<Vec<Arc<Entry>>>>,
    #[cfg(feature = "uploads")]
    pub library: Option<crate::uploads::Library>,
    /// Events that the app itself declared.
    pub app_events: Vec<Event>,
    pub(crate) store: Box<dyn AnyStore>,
    data: RwLock<Arc<PluginData>>,
    active: RwLock<Arc<Vec<Active>>>,
    /// Two people saving at once must not undo each other's change.
    pub(crate) saving: tokio::sync::Mutex<()>,
}

/// What someone wants to change about a plugin.
#[derive(Clone, Default)]
pub(crate) struct Change {
    pub on: Option<bool>,
    /// New values. A secret that is empty stays as it was.
    pub settings: Option<BTreeMap<String, String>>,
    /// Secrets to remove.
    pub clear: HashSet<String>,
    /// The id of earlier settings to use again.
    pub put_back: Option<String>,
}

/// Why a change was not saved.
pub(crate) enum Refused {
    /// What is wrong with it: in general, and per setting.
    Invalid(String, BTreeMap<String, String>),
    Failed(HttpError),
}

pub(crate) const NOT_YET: &str = "Not saved yet: look at the marked fields.";

impl Registry {
    pub fn new(entries: Vec<Entry>, app_events: Vec<Event>, store: Box<dyn AnyStore>) -> Self {
        Self {
            entries: RwLock::new(Arc::new(entries.into_iter().map(Arc::new).collect())),
            #[cfg(feature = "uploads")]
            library: None,
            app_events,
            store,
            data: RwLock::default(),
            active: RwLock::default(),
            saving: tokio::sync::Mutex::default(),
        }
    }

    pub async fn load(&self) -> Result<(), HttpError> {
        let data = self.store.load().await?;
        #[cfg(feature = "uploads")]
        if let Some(library) = &self.library {
            let mut entries = Vec::clone(&self.entries());
            entries.extend(library.start_all(&data).await);
            *self.entries.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(entries);
        }
        self.keep(data);
        Ok(())
    }

    /// Whether people can add plugins while the app runs.
    pub fn can_grow(&self) -> bool {
        #[cfg(feature = "uploads")]
        return self.library.is_some();
        #[cfg(not(feature = "uploads"))]
        false
    }

    pub fn entries(&self) -> Arc<Vec<Arc<Entry>>> {
        Arc::clone(&self.entries.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn entry(&self, key: &str) -> Option<Arc<Entry>> {
        let entries = self.entries();
        entries.iter().find(|e| e.info.key == key).cloned()
    }

    pub fn data(&self) -> Arc<PluginData> {
        Arc::clone(&self.data.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn for_a_copy(&self) -> PluginData {
        let data = self.data();
        let mut copy = PluginData::default();
        for entry in self.entries().iter().filter(|entry| !entry.uploaded) {
            let key = &entry.info.key;
            let Some(state) = data.plugins.get(key) else {
                continue;
            };
            let secret = |name: &str| {
                let found = entry.info.settings.iter().find(|s| s.key == name);
                found.is_none_or(|s| matches!(s.kind, SettingKind::Secret))
            };
            let does_things = (entry.needs.iter())
                .any(|need| matches!(need, Need::SendsTo(_) | Need::CostsMoney))
                || entry
                    .info
                    .settings
                    .iter()
                    .any(|s| matches!(s.kind, SettingKind::Secret));
            let mut state = PluginState {
                on: state.on && !does_things,
                settings: state.settings.clone(),
                ..PluginState::default()
            };
            state.settings.retain(|name, _| !secret(name));
            copy.plugins.insert(key.clone(), state);
        }
        copy
    }

    pub fn state(&self, key: &str) -> PluginState {
        self.data().plugins.get(key).cloned().unwrap_or_default()
    }

    /// The plugins that do their work now.
    pub fn active(&self) -> Arc<Vec<Active>> {
        Arc::clone(&self.active.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn keep(&self, data: PluginData) {
        let mut active = Vec::new();
        for entry in self.entries().iter() {
            let state = data.plugins.get(&entry.info.key).filter(|s| s.on);
            let Some(state) = state else {
                entry.jobs.iter().for_each(Task::rest);
                continue;
            };
            let settings = entry.settings(state);
            if let Some(missing) = entry.missing(&settings) {
                tracing::warn!("plugin {} is on but can't work: {missing}", entry.info.key);
                entry.jobs.iter().for_each(Task::rest);
                continue;
            }
            active.push(entry.activate(settings));
        }
        *self.data.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(data);
        *self.active.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(active);
    }

    /// The jobs that should start now.
    pub fn due(&self, now: Instant) -> Vec<(Active, usize)> {
        let active = self.active();
        let all = active.iter().flat_map(|plugin| {
            let jobs = 0..plugin.entry.jobs.len();
            jobs.map(move |job| (plugin, job))
        });
        all.enumerate()
            .filter(|(order, (plugin, job))| plugin.entry.jobs[*job].is_due(now, *order))
            .map(|(_, (plugin, job))| (plugin.clone(), job))
            .collect()
    }

    /// Plugins that are on but don't do well: their key and what is wrong.
    pub fn warning(&self, entry: &Entry, state: &PluginState) -> Option<String> {
        if !state.on {
            return None;
        }
        let settings = entry.settings(state);
        entry.missing(&settings).or_else(|| {
            let health = quietly(&entry.info.key, || entry.plugin.health(&settings));
            match health {
                Some(Health::Ok) => None,
                Some(Health::Warning(why)) => Some(why),
                None => Some("It can't tell how it is doing.".to_string()),
            }
        })
    }

    pub fn warnings(&self) -> usize {
        let data = self.data();
        let entries = self.entries();
        let states = entries.iter().filter_map(|entry| {
            let state = data.plugins.get(&entry.info.key)?;
            self.warning(entry, state)
        });
        states.count()
    }

    pub async fn change(&self, who: &str, entry: &Entry, change: Change) -> Result<(), Refused> {
        let _one_at_a_time = self.saving.lock().await;
        let (key, now) = (&entry.info.key, time::now());
        let mut data = PluginData::clone(&self.data());
        let state = data.plugins.entry(key.clone()).or_default();
        let old = state.settings.clone();
        let mut done = Vec::new();

        if let Some(id) = &change.put_back {
            let Some(version) = state.history.iter().find(|v| v.id == *id) else {
                let gone = "Those settings are not kept any more.".to_string();
                return Err(Refused::Invalid(gone, BTreeMap::new()));
            };
            done.push(format!(
                "put back the settings of before {}",
                time::show(version.at)
            ));
            state.settings = version.settings.clone();
            // Only a problem while it is on; `missing` says it otherwise.
            if let Some(missing) = entry.missing(&entry.settings(state)).filter(|_| state.on) {
                let problem = format!("Those settings don't work any more. {missing}");
                return Err(Refused::Invalid(problem, BTreeMap::new()));
            }
        } else if let Some(new) = &change.settings {
            let mut wrong = BTreeMap::new();
            for setting in &entry.info.settings {
                let clear = change.clear.contains(&setting.key);
                let before = state.settings.get(&setting.key);
                match setting.read(new.get(&setting.key), before, clear) {
                    Ok(value) => {
                        state.settings.insert(setting.key.clone(), value);
                    }
                    Err(problem) => {
                        wrong.insert(setting.key.clone(), problem);
                    }
                }
            }
            if !wrong.is_empty() {
                return Err(Refused::Invalid(NOT_YET.to_string(), wrong));
            }
            if let Err(Wrong { key, message }) = entry.plugin.check(&entry.settings(state)) {
                return Err(match key {
                    Some(key) => {
                        let wrong = BTreeMap::from([(key, message)]);
                        Refused::Invalid(NOT_YET.to_string(), wrong)
                    }
                    None => Refused::Invalid(message, BTreeMap::new()),
                });
            }
        }
        if state.settings != old {
            let changed = entry.changed(&old, &state.settings);
            if done.is_empty() {
                done.push(format!("changed {}", changed.join(", ")));
            }
            if !old.is_empty() {
                let version = PluginVersion {
                    id: uuid::Uuid::new_v4().to_string(),
                    at: now,
                    who: who.to_string(),
                    settings: old,
                };
                state.history.insert(0, version);
                state.history.truncate(VERSIONS);
            }
        }
        if let Some(on) = change.on {
            if on && let Some(missing) = entry.missing(&entry.settings(state)) {
                let problem = format!("{} can't be switched on yet. {missing}", entry.info.name);
                return Err(Refused::Invalid(problem, BTreeMap::new()));
            }
            if state.on != on {
                done.push(format!("switched {}", if on { "on" } else { "off" }));
            }
            state.on = on;
        }
        if done.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "sign-in")]
        if let BuiltIn::SignIn(_) = entry.built_in {
            let settings = entry.settings(&data.plugins[key]);
            sign_in::tidy(&mut data, &settings);
        }
        data.note(who, &entry.info.name, &done.join(", "));
        tracing::info!("admin {who}, plugin {key}: {}", done.join(", "));
        self.store.save(&data).await.map_err(Refused::Failed)?;
        self.keep(data);
        Ok(())
    }

    /// Add a line to the list of changes for something that is not a setting.
    pub async fn note(&self, who: &str, what: &str) -> Result<(), HttpError> {
        let _one_at_a_time = self.saving.lock().await;
        let mut data = PluginData::clone(&self.data());
        data.note(who, "", what);
        self.keep_saved(data).await
    }

    /// Tie an address to the account that logs in with it for the first time. `false`: another
    /// account has it.
    #[cfg(feature = "sign-in")]
    pub async fn remember(&self, key: &str, account: &SignedIn) -> Result<bool, HttpError> {
        let _one_at_a_time = self.saving.lock().await;
        let mut data = PluginData::clone(&self.data());
        match data.signed_in.get(key) {
            Some(known) if known == account => return Ok(true),
            Some(known) if known.id != account.id => return Ok(false),
            // It went to another organization, or left one.
            Some(_) => {}
            None => data.note(key, "", "logged in for the first time"),
        }
        data.signed_in.insert(key.to_string(), account.clone());
        self.keep_saved(data).await.map(|()| true)
    }

    /// Save something that changes nothing about which plugins work.
    pub(crate) async fn keep_saved(&self, data: PluginData) -> Result<(), HttpError> {
        self.store.save(&data).await?;
        *self.data.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(data);
        Ok(())
    }
}

impl PluginData {
    pub(crate) fn note(&mut self, who: &str, plugin: &str, what: &str) {
        let line = PluginChange {
            at: time::now(),
            who: who.to_string(),
            plugin: plugin.to_string(),
            what: what.to_string(),
        };
        self.log.insert(0, line);
        self.log.truncate(CHANGES);
    }
}

/// Run a small piece of a plugin that must not take the panel or a page down with it.
fn quietly<T>(key: &str, work: impl FnOnce() -> T) -> Option<T> {
    let done = catch_unwind(AssertUnwindSafe(work));
    if done.is_err() {
        tracing::error!("plugin {key} panicked");
    }
    done.ok()
}

impl Entry {
    pub fn new(plugin: impl Plugin) -> Self {
        let mut needs = plugin.needs();
        let routes = plugin.routes();
        if !routes.is_empty() && !needs.contains(&Need::PublicPages) {
            needs.push(Need::PublicPages);
        }
        let hosts = needs.iter().filter_map(|need| match need {
            Need::LoadsInBrowser(host) => Some(host.clone()),
            _ => None,
        });
        Self {
            info: plugin.info(),
            hosts: hosts.collect(),
            needs,
            routes,
            events: plugin.events(),
            jobs: plugin.jobs().into_iter().map(Task::new).collect(),
            built_in: BuiltIn::of(&plugin),
            plugin: Arc::new(plugin),
            uploaded: false,
        }
    }

    /// The tags that `fill` puts in, without those that load from a host nobody declared.
    fn tags(&self, fill: impl FnOnce(&mut Head)) -> Vec<Tag> {
        let key = &self.info.key;
        let tags = quietly(key, || {
            let mut head = Head::default();
            fill(&mut head);
            head.tags
        });
        let mut tags = tags.unwrap_or_default();
        tags.retain(|tag| {
            let fine = tag.loads().is_none_or(|from| may_load(from, &self.hosts));
            if !fine {
                let from = tag.loads().unwrap_or_default();
                tracing::error!(
                    "plugin {key}: {from} is left out of the pages; its host must be declared \
                     with Need::LoadsInBrowser, and it must start with https://"
                );
            }
            fine
        });
        tags
    }

    fn activate(self: &Arc<Self>, settings: Settings) -> Active {
        let key = &self.info.key;
        Active {
            entry: Arc::clone(self),
            key: key.clone(),
            plugin: Arc::clone(&self.plugin),
            tags: Arc::new(self.tags(|head| self.plugin.head(&settings, head))),
            widget: quietly(key, || self.plugin.widget(&settings)).flatten(),
            settings: Arc::new(settings),
        }
    }

    /// The saved values, and the defaults for what nobody filled in yet.
    pub fn settings(&self, state: &PluginState) -> Settings {
        self.info
            .settings
            .iter()
            .map(|s| {
                let saved = state.settings.get(&s.key);
                (s.key.clone(), saved.unwrap_or(&s.default).clone())
            })
            .collect()
    }

    /// The labels of the settings that differ.
    pub fn changed(
        &self,
        old: &BTreeMap<String, String>,
        new: &BTreeMap<String, String>,
    ) -> Vec<String> {
        let value = |all: &BTreeMap<String, String>, s: &Setting| {
            all.get(&s.key).unwrap_or(&s.default).clone()
        };
        let settings = self.info.settings.iter();
        settings
            .filter(|s| value(old, s) != value(new, s))
            .map(|s| s.label.clone())
            .collect()
    }

    /// Why it can't work now, as a sentence.
    pub fn missing(&self, settings: &Settings) -> Option<String> {
        let empty: Vec<&str> = self
            .info
            .settings
            .iter()
            .filter(|s| s.required && settings.get(&s.key).trim().is_empty())
            .map(|s| s.label.as_str())
            .collect();
        if !empty.is_empty() {
            return Some(format!("Fill this in first: {}.", empty.join(", ")));
        }
        let wrong = || self.plugin.check(settings).err().map(|w| w.message);
        self.plugin.missing().or_else(wrong)
    }

    pub fn task(&self, key: &str) -> Result<&Task, HttpError> {
        let mut jobs = self.jobs.iter();
        jobs.find(|task| task.job.key == key)
            .ok_or_else(|| abort(404, "There is no such job."))
    }
}

impl Setting {
    /// The value to save, or what is wrong with it.
    fn read(
        &self,
        new: Option<&String>,
        old: Option<&String>,
        clear: bool,
    ) -> Result<String, String> {
        let new = new.map(String::as_str).unwrap_or_default();
        let value = match &self.kind {
            SettingKind::Switch => return Ok((new == "true").to_string()),
            SettingKind::Choice(choices) => {
                return match choices.iter().any(|c| c == new) {
                    true => Ok(new.to_string()),
                    false => Err("Choose one of the options.".to_string()),
                };
            }
            SettingKind::Long => new.replace("\r\n", "\n").trim().to_string(),
            SettingKind::Text | SettingKind::Number { .. } | SettingKind::Date => {
                new.trim().to_string()
            }
            SettingKind::Secret if clear => String::new(),
            SettingKind::Secret if new.trim().is_empty() => old.cloned().unwrap_or_default(),
            SettingKind::Secret => new.trim().to_string(),
        };
        if value.is_empty() {
            return match self.required {
                true => Err("Fill this in.".to_string()),
                false => Ok(value),
            };
        }
        match self.kind {
            SettingKind::Number { min, max } => read_number(&value, min, max),
            SettingKind::Date if !time::is_date(&value) => {
                Err("Enter a date, like 2026-12-29.".to_string())
            }
            _ => Ok(value),
        }
    }
}

/// `12,5` is fine too.
fn read_number(text: &str, min: Option<f64>, max: Option<f64>) -> Result<String, String> {
    let number: f64 = text
        .replace(',', ".")
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite())
        .ok_or("Enter a number.")?;
    let (low, high) = (
        min.is_some_and(|min| number < min),
        max.is_some_and(|max| number > max),
    );
    match (min, max) {
        (Some(min), Some(max)) if low || high => Err(format!("Enter {min} to {max}.")),
        (Some(min), _) if low => Err(format!("Enter {min} or more.")),
        (_, Some(max)) if high => Err(format!("Enter {max} or less.")),
        _ => Ok(number.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        let read = |s: Setting, text: &str| s.read(Some(&text.to_string()), None, false);
        let count = || Setting::number("n", "N").min(1.0).max(20.0);
        assert_eq!(read(count(), " 2,50 "), Ok("2.5".into()));
        assert_eq!(read(count(), "20"), Ok("20".into()));
        assert_eq!(read(count(), ""), Ok("".into()));
        assert_eq!(read(count(), "21"), Err("Enter 1 to 20.".into()));
        assert_eq!(read(count(), "many"), Err("Enter a number.".into()));
        assert_eq!(read(count(), "NaN"), Err("Enter a number.".into()));
        let low = Setting::number("n", "N").min(0.5);
        assert_eq!(read(low, "0"), Err("Enter 0.5 or more.".into()));
        assert!(read(Setting::date("d", "D"), "2026-02-30").is_err());
        assert_eq!(
            read(Setting::date("d", "D"), "2026-02-28"),
            Ok("2026-02-28".into())
        );
    }

    #[test]
    fn jobs_wait_their_turn() {
        let every = |seconds| {
            let every = Duration::from_secs(seconds);
            Task::new(Job::every(every, "x", "X"))
        };
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let (hour, other) = (every(3600), every(3600));
        assert!(!hour.is_due(at(0), 0) && !other.is_due(at(0), 1));
        assert!(!hour.is_due(at(4), 0));
        assert!(
            hour.is_due(at(5), 0) && !other.is_due(at(5), 1),
            "not all at once"
        );
        assert!(other.is_due(at(8), 1));
        assert!(!hour.is_due(at(3000), 0) && hour.is_due(at(3605), 0));
        hour.rest();
        assert!(
            !hour.is_due(at(9000), 0),
            "switched off and on: it starts afresh"
        );
        let quick = every(1);
        assert!(!quick.is_due(at(0), 9) && quick.is_due(at(1), 9));
    }
}
