//! Plugins that people upload in the panel.
//!
//! An upload is only read, not run, until someone with full rights has seen what it asks for and
//! said yes to exactly that file. From then on it runs in a [`sandbox`], with only what was asked.

mod manifest;
mod sandbox;
mod shelf;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hive_core::protect::{Counter, visitor};
use hive_core::{
    HttpError, Method, OrAbort, Reply, Request, Response, StatusCode, abort, header, json, request,
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

use crate::outside::Outside;
use crate::panel::{Ask, BrokenView, Panel, UploadedView, UploadsView, WaitingView};
use crate::plugin::{
    Ctx, Event, Found, Health, Job, Need, Plugin, PluginInfo, Route, Screen, Settings, Wrong, hears,
};
use crate::plugin_store::{Approval, JsonFile, PluginData, UploadedPlugin};
use crate::registry::{Entry, Registry};
use crate::time;
use manifest::Manifest;
use sandbox::{Budget, Done, Means, Sandbox, plain};
use shelf::Shelf;

/// The largest file, in bytes.
const MOST_FILE: usize = 4 * 1024 * 1024;
/// Uploads that nobody said yes or no to.
const MOST_WAITING: usize = 10;
const MOST_PLUGINS: usize = 50;
/// Calls of one plugin at the same time, and how long another waits for its turn.
const AT_ONCE: usize = 4;
const PATIENCE: Duration = Duration::from_secs(5);
/// Of a request to a public address of a plugin.
const MOST_BODY: usize = 256 * 1024;
/// Failures in a row before the store warns.
const FAILS_OFTEN: u32 = 3;

const PAGE: Budget = Budget {
    steps: 300_000_000,
    time: Duration::from_secs(10),
};
const EVENT: Budget = Budget {
    steps: 600_000_000,
    time: Duration::from_secs(25),
};
const JOB: Budget = Budget {
    steps: 3_000_000_000,
    time: Duration::from_secs(50),
};

/// Lets people with full rights add plugins in the panel, without building the app again:
/// `Admin::new().uploads(Uploads::new("data/plugins"))`.
///
/// The folder holds their files and what they keep. Only the app must be able to write in it.
/// With several servers every one has its own folder, so upload on each, or use one server.
#[derive(Debug, Clone)]
pub struct Uploads {
    pub(crate) folder: PathBuf,
}

impl Uploads {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }
}

/// Everything about uploads while the app runs.
pub(crate) struct Library {
    folder: PathBuf,
    /// Names that an uploaded plugin can't have.
    taken: HashSet<String>,
    outside: Arc<Outside>,
    /// What plugins keep. There is one for each, whatever its version.
    shelves: Mutex<HashMap<String, Arc<Shelf>>>,
    /// Plugins that someone said yes to, but that can't be started: their key and why.
    broken: Mutex<BTreeMap<String, String>>,
}

impl Library {
    pub fn new(uploads: Uploads, taken: HashSet<String>) -> Self {
        Self {
            folder: uploads.folder,
            taken,
            outside: Arc::new(Outside::new()),
            shelves: Mutex::default(),
            broken: Mutex::default(),
        }
    }

    fn file(&self, id: &str) -> PathBuf {
        self.folder.join(format!("{id}.wasm"))
    }

    fn broken(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.broken.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn shelf(&self, key: &str) -> Result<Arc<Shelf>, String> {
        let mut shelves = self.shelves.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(shelf) = shelves.get(key) {
            return Ok(Arc::clone(shelf));
        }
        let shelf = Arc::new(Shelf::open(self.folder.join(format!("{key}.json")))?);
        shelves.insert(key.to_string(), Arc::clone(&shelf));
        Ok(shelf)
    }

    /// Get a plugin ready that someone said yes to. Only if the file is still the same one.
    async fn start(&self, id: &str) -> Result<Arc<Entry>, String> {
        let file = tokio::fs::read(self.file(id)).await;
        let file = file.map_err(|e| format!("Its file can't be read: {e}."))?;
        let wanted = id.to_string();
        let opened = tokio::task::spawn_blocking(move || match id_of(&file) == wanted {
            true => Sandbox::open(&file),
            false => Err("Its file was changed after someone said yes to it.".to_string()),
        });
        let (manifest, sandbox) = opened.await.map_err(|e| e.to_string())??;
        if self.taken.contains(&manifest.key) {
            return Err(format!(
                "The app itself has something called `{}`.",
                manifest.key
            ));
        }
        let shelf = self.shelf(&manifest.key)?;
        let plugin = Uploaded::new(manifest, sandbox, shelf, Arc::clone(&self.outside));
        let mut entry = Entry::new(plugin);
        // Its addresses are in the list one by one.
        entry.needs.retain(|need| *need != Need::PublicPages);
        entry.uploaded = true;
        Ok(Arc::new(entry))
    }

    /// All that someone said yes to, when the app starts. One that fails doesn't stop the app.
    pub async fn start_all(&self, data: &PluginData) -> Vec<Arc<Entry>> {
        let mut entries = Vec::new();
        for one in data.uploaded.iter().filter(|u| u.approved.is_some()) {
            match self.start(&one.file).await {
                Ok(entry) => entries.push(entry),
                Err(why) => {
                    tracing::error!("uploaded plugin {}: {why}", one.key);
                    self.broken().insert(one.key.clone(), why);
                }
            }
        }
        entries
    }

    async fn delete(&self, id: &str) {
        let path = self.file(id);
        if let Err(e) = tokio::fs::remove_file(&path).await {
            tracing::warn!("can't delete {}: {e}", path.display());
        }
    }
}

/// The hash of the file: what someone said yes to is this file and no other.
fn id_of(file: &[u8]) -> String {
    let hash = Sha256::digest(file);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_manifest(one: &UploadedPlugin) -> Manifest {
    serde_json::from_value(one.manifest.clone()).unwrap_or_default()
}

fn sentences(manifest: &Manifest) -> Vec<String> {
    manifest.needs().iter().map(Need::in_words).collect()
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} kB", bytes.div_ceil(1000)),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

fn gone() -> HttpError {
    abort(
        409,
        "This upload is not waiting any more. Look at the list again.",
    )
}

impl Registry {
    fn library(&self) -> Result<&Library, HttpError> {
        self.library.as_ref().or_404()
    }

    /// Save, and only then use it.
    async fn put(
        &self,
        data: PluginData,
        key: &str,
        new: Option<Arc<Entry>>,
    ) -> Result<(), HttpError> {
        self.store.save(&data).await?;
        let mut entries = Vec::clone(&self.entries());
        entries.retain(|e| e.info.key != key);
        entries.extend(new);
        *self.entries.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(entries);
        self.keep(data);
        Ok(())
    }
}

impl Panel {
    /// What the store shows about uploads; `None` if this app has none.
    pub fn uploads(&self) -> Option<UploadsView> {
        let library = self.plugins.library.as_ref()?;
        let data = self.plugins.data();
        let waiting = data
            .uploaded
            .iter()
            .filter(|u| u.approved.is_none())
            .map(|new| {
                let manifest = read_manifest(new);
                let old = data
                    .uploaded
                    .iter()
                    .find(|u| u.key == new.key && u.approved.is_some())
                    .map(read_manifest);
                let before = old.as_ref().map(sentences);
                let asks = sentences(&manifest).into_iter().map(|text| Ask {
                    new: before.as_ref().is_some_and(|b| !b.contains(&text)),
                    text,
                });
                WaitingView {
                    id: new.file.clone(),
                    asks: asks.collect(),
                    replaces: old.map(|old| old.version),
                    size: size(new.size),
                    who: new.who.clone(),
                    when: time::show(new.at),
                    key: manifest.key,
                    name: manifest.name,
                    version: manifest.version,
                    about: manifest.about,
                    icon: manifest.icon.unwrap_or("plug".to_string()),
                }
            });
        let broken = library.broken();
        let broken = broken.iter().map(|(key, why)| {
            let one = data.uploaded.iter().find(|u| u.key == *key);
            BrokenView {
                key: key.clone(),
                name: one.map(read_manifest).unwrap_or_default().name,
                why: why.clone(),
            }
        });
        Some(UploadsView {
            waiting: waiting.collect(),
            broken: broken.collect(),
            most: size(MOST_FILE as u64),
        })
    }

    /// What is known about a plugin because someone uploaded it.
    pub fn uploaded(&self, key: &str) -> Option<UploadedView> {
        let data = self.plugins.data();
        let mut all = data.uploaded.iter();
        let one = all.find(|u| u.key == key && u.approved.is_some())?;
        let approval = one.approved.as_ref()?;
        Some(UploadedView {
            version: read_manifest(one).version,
            size: size(one.size),
            when: time::show(approval.at),
            who: approval.who.clone(),
        })
    }

    /// Take in a file. It waits, and does nothing, until someone says yes to it.
    pub async fn upload(&self, who: &str, file: Bytes) -> Result<String, HttpError> {
        let library = self.plugins.library()?;
        if file.is_empty() {
            return Err(abort(422, "Choose a file first."));
        }
        if file.len() > MOST_FILE {
            let most = size(MOST_FILE as u64);
            return Err(abort(422, format!("The file is larger than {most}.")));
        }
        let bytes = file.clone();
        let opened = tokio::task::spawn_blocking(move || {
            Sandbox::open(&bytes).map(|(manifest, _)| (id_of(&bytes), manifest))
        });
        let (id, manifest) = opened.await?.map_err(|why| abort(422, why))?;
        if library.taken.contains(&manifest.key) {
            let why = format!("This app itself has something called `{}`.", manifest.key);
            return Err(abort(422, why));
        }

        let _one_at_a_time = self.plugins.saving.lock().await;
        let mut data = PluginData::clone(&self.plugins.data());
        if data.uploaded.iter().any(|u| u.file == id) {
            return Err(abort(422, "This same file is here already."));
        }
        // A newer upload of the same plugin takes the place of one that still waits.
        let old: Vec<String> = data
            .uploaded
            .extract_if(.., |u| u.key == manifest.key && u.approved.is_none())
            .map(|u| u.file)
            .collect();
        let waiting = data
            .uploaded
            .iter()
            .filter(|u| u.approved.is_none())
            .count();
        if waiting >= MOST_WAITING {
            return Err(abort(422, "Say yes or no to the uploads that wait first."));
        }
        let path = library.file(&id);
        let shown = path.display().to_string();
        tokio::task::spawn_blocking(move || JsonFile::write(&path, &file).map(|()| file.len()))
            .await?
            .map_err(|e| HttpError::internal(format!("can't write {shown}: {e}")))
            .map(|size| {
                data.uploaded.push(UploadedPlugin {
                    key: manifest.key.clone(),
                    file: id,
                    size: size as u64,
                    at: time::now(),
                    who: who.to_string(),
                    approved: None,
                    manifest: json!(manifest),
                });
            })?;
        let (name, version) = (&manifest.name, &manifest.version);
        data.note(who, name, &format!("uploaded version {version}"));
        tracing::info!("admin {who} uploaded plugin {} {version}", manifest.key);
        self.plugins.keep_saved(data).await?;
        for id in old {
            library.delete(&id).await;
        }
        Ok(format!("{name} is uploaded. Look at what it asks for."))
    }

    /// Say yes to an upload. From now on it is a plugin like the others; a new one is still off.
    /// Gives a message and the key of the plugin.
    pub async fn approve(&self, who: &str, id: &str) -> Result<(String, String), HttpError> {
        let library = self.plugins.library()?;
        let _one_at_a_time = self.plugins.saving.lock().await;
        let mut data = PluginData::clone(&self.plugins.data());
        let waits = |u: &&mut UploadedPlugin| u.file == id && u.approved.is_none();
        let new = data.uploaded.iter_mut().find(waits).ok_or_else(gone)?;
        let entry = library.start(id).await.map_err(|why| abort(422, why))?;
        new.approved = Some(Approval {
            at: time::now(),
            who: who.to_string(),
        });
        let manifest = read_manifest(new);
        let key = manifest.key;
        let old: Vec<String> = data
            .uploaded
            .extract_if(.., |u| u.key == key && u.file != id)
            .map(|u| u.file)
            .collect();
        let count = data.uploaded.iter().filter(|u| u.approved.is_some());
        if count.count() > MOST_PLUGINS {
            return Err(abort(422, "There are too many uploaded plugins."));
        }
        let (name, version) = (&manifest.name, &manifest.version);
        data.note(who, name, &format!("said yes to version {version}"));
        tracing::info!("admin {who} said yes to plugin {key} {version} ({id})");
        self.plugins.put(data, &key, Some(entry)).await?;
        library.broken().remove(&key);
        let notice = match old.is_empty() {
            true => format!("{name} is installed. Switch it on when you are ready."),
            false => format!("{name} is now version {version}."),
        };
        for id in old {
            library.delete(&id).await;
        }
        Ok((notice, key))
    }

    /// Say no to an upload that waits.
    pub async fn refuse(&self, who: &str, id: &str) -> Result<String, HttpError> {
        let library = self.plugins.library()?;
        let _one_at_a_time = self.plugins.saving.lock().await;
        let mut data = PluginData::clone(&self.plugins.data());
        let mut waiting = data.uploaded.iter();
        let at = waiting.position(|u| u.file == id && u.approved.is_none());
        let one = data.uploaded.remove(at.ok_or_else(gone)?);
        let name = read_manifest(&one).name;
        data.note(who, &name, "threw the upload away");
        self.plugins.keep_saved(data).await?;
        library.delete(id).await;
        Ok(format!("The upload of {name} is thrown away."))
    }

    /// Take away an uploaded plugin, with its settings and everything it kept.
    pub async fn remove(&self, who: &str, key: &str) -> Result<String, HttpError> {
        let library = self.plugins.library()?;
        let _one_at_a_time = self.plugins.saving.lock().await;
        let mut data = PluginData::clone(&self.plugins.data());
        let gone = |u: &mut UploadedPlugin| u.key == key && u.approved.is_some();
        let gone: Vec<UploadedPlugin> = data.uploaded.extract_if(.., gone).collect();
        let name = read_manifest(gone.first().or_404()?).name;
        data.plugins.remove(key);
        data.note(who, &name, "removed it, with everything it kept");
        tracing::info!("admin {who} removed plugin {key}");
        self.plugins.put(data, key, None).await?;
        library.broken().remove(key);
        for one in &gone {
            library.delete(&one.file).await;
        }
        let shelf = {
            let mut shelves = library
                .shelves
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            shelves.remove(key)
        };
        match shelf {
            Some(shelf) => shelf.remove().await?,
            // It was broken, so nobody opened it.
            None => shelf::remove(&library.folder.join(format!("{key}.json")))?,
        }
        Ok(format!("{name} is removed."))
    }
}

// --- one plugin ---

/// An uploaded plugin, that works like one that is part of the app.
struct Uploaded {
    manifest: Arc<Manifest>,
    sandbox: Arc<Sandbox>,
    shelf: Arc<Shelf>,
    outside: Arc<Outside>,
    room: Arc<Semaphore>,
    /// How often one visitor may ask each of its addresses.
    turns: Vec<Counter>,
    /// Failures in a row, and why it failed the last time.
    failed: Mutex<(u32, String)>,
}

/// The answer to a request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default = "ok")]
    status: u16,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    body: String,
    /// Send the visitor to another address.
    #[serde(default)]
    to: Option<String>,
    /// How long browsers may keep it.
    #[serde(default)]
    keep_seconds: Option<u32>,
}

fn ok() -> u16 {
    200
}

impl Uploaded {
    fn new(manifest: Manifest, sandbox: Sandbox, shelf: Arc<Shelf>, outside: Arc<Outside>) -> Self {
        let turns = manifest.routes.iter().map(|route| {
            let most = route.per_minute.unwrap_or(60).max(1);
            Counter::new(most, Duration::from_secs(60))
        });
        Self {
            turns: turns.collect(),
            manifest: Arc::new(manifest),
            sandbox: Arc::new(sandbox),
            shelf,
            outside,
            room: Arc::new(Semaphore::new(AT_ONCE)),
            failed: Mutex::default(),
        }
    }

    /// Let it do something: `more` says what `call` is about.
    async fn call(
        &self,
        ctx: &Ctx,
        call: &str,
        more: Value,
        budget: Budget,
    ) -> Result<Value, HttpError> {
        let room = Arc::clone(&self.room).acquire_owned();
        let room = match tokio::time::timeout(PATIENCE, room).await {
            Ok(Ok(room)) => room,
            _ => return Err(abort(503, "It is too busy now. Try again later.")),
        };
        let now = time::now();
        let what = json!({
            "call": call,
            "now": time::stamp(now),
            "seconds": now,
            "settings": ctx.settings.all(),
            "with": more,
        });
        let means = Means {
            manifest: Arc::clone(&self.manifest),
            shelf: Arc::clone(&self.shelf),
            outside: Arc::clone(&self.outside),
            settings: Arc::clone(&ctx.settings),
        };
        let (sandbox, shelf) = (Arc::clone(&self.sandbox), Arc::clone(&self.shelf));
        let handle = Handle::current();
        // It ends by itself, and saves what it kept, also when nobody waits for it any more.
        let ran = tokio::task::spawn_blocking(move || {
            let ran = sandbox.run(&what, budget, means, handle.clone());
            drop(room);
            (ran, handle.block_on(shelf.save()))
        });
        let (ran, saved) = ran.await?;
        {
            let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
            match &ran {
                Ok(_) => *failed = Default::default(),
                Err(why) => *failed = (failed.0.saturating_add(1), why.clone()),
            }
        }
        saved?;
        let Done { value, events } = ran.map_err(HttpError::internal)?;
        for (name, data) in events {
            ctx.emit(name, &data);
        }
        Ok(value)
    }

    /// The same, for what gives a sentence.
    async fn say(
        &self,
        ctx: &Ctx,
        call: &str,
        more: Value,
        budget: Budget,
    ) -> Result<String, HttpError> {
        let said = self.call(ctx, call, more, budget).await?;
        Ok(plain(said.as_str().unwrap_or_default(), 300))
    }

    fn page(&self, page: Page) -> Reply {
        let odd = |what: &str| HttpError::internal(format!("its answer has an odd {what}"));
        let status = StatusCode::from_u16(page.status).ok();
        let status = status.filter(|s| (200..600).contains(&s.as_u16()));
        let mut resp = Response::new(page.body).with_status(status.ok_or_else(|| odd("status"))?);
        if let Some(to) = page.to {
            // Not to anywhere: links to this site must not lead people to a fake one.
            let inside = to.starts_with('/') && !to.starts_with("//") && !to.contains('\\');
            if !inside || to.chars().any(|c| !c.is_ascii_graphic()) {
                return Err(odd("address to go to"));
            }
            resp = resp
                .with_status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, to);
        }
        let kind = page.kind.unwrap_or("text/plain; charset=utf-8".to_string());
        let kind = header::HeaderValue::from_str(&kind).map_err(|_| odd("kind"))?;
        let keep = match page.keep_seconds {
            Some(seconds) => format!("public, max-age={seconds}"),
            None => "no-store".to_string(),
        };
        Ok(resp
            .header(header::CONTENT_TYPE, kind)
            .header(header::CACHE_CONTROL, keep)
            // Without this a page could use the session of whoever opens it, also of someone in
            // the panel. With it, it is a page without scripts that belongs to no site.
            .header(
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src 'self' data:; \
                 frame-ancestors 'none'",
            )
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
    }
}

impl Plugin for Uploaded {
    fn info(&self) -> PluginInfo {
        self.manifest.info()
    }

    fn needs(&self) -> Vec<Need> {
        self.manifest.needs()
    }

    fn missing(&self) -> Option<String> {
        match self.manifest.hosts.is_empty() {
            true => None,
            false => self.outside.missing(),
        }
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let keys = self.manifest.hosts.iter();
        for key in keys.filter_map(|host| host.strip_prefix("setting:")) {
            let text = settings.get(key);
            if !text.is_empty() {
                let read = self.outside.address(text);
                read.map_err(|problem| Wrong::at(key, problem))?;
            }
        }
        Ok(())
    }

    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        self.say(ctx, "try", Value::Null, EVENT).await
    }

    fn routes(&self) -> Vec<Route> {
        self.manifest.routes()
    }

    async fn on_route(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        let method = match req.method() {
            &Method::HEAD => Method::GET,
            other => other.clone(),
        };
        let mut routes = self.manifest.routes.iter();
        let fits = |r: &manifest::RouteLine| r.path == path && r.method.method() == method;
        let at = routes.position(fits).or_404()?;
        let who = request().remote_addr.map(visitor).unwrap_or_default();
        if let Err(wait) = self.turns[at].take(who, Instant::now()) {
            let seconds = wait.as_secs_f64().ceil().max(1.0) as u64;
            return Err(abort(429, "Too many requests, try again later")
                .with_header(header::RETRY_AFTER, header::HeaderValue::from(seconds)));
        }
        let query: Vec<(String, String)> = request().args()?;
        let text = |name: &str| {
            let value = req.headers().get(name).and_then(|v| v.to_str().ok());
            value.map(str::to_string)
        };
        let kind = text("content-type").unwrap_or_default();
        let headers = self.manifest.routes[at].headers.iter();
        let headers: BTreeMap<&String, String> = headers
            .filter_map(|name| Some((name, text(name)?)))
            .collect();
        let body = req.into_bytes().await?;
        if body.len() > MOST_BODY {
            return Err(abort(413, "This is too large."));
        }
        let body = String::from_utf8(body.to_vec());
        let body = body.map_err(|_| abort(400, "Only text can be sent here."))?;
        let more = json!({
            "method": method.as_str(),
            "path": path,
            "query": query,
            "headers": headers,
            "kind": kind,
            "body": body,
        });
        let page = self.call(ctx, "route", more, PAGE).await?;
        let page = serde_json::from_value(page);
        self.page(page.map_err(|_| HttpError::internal("its answer can't be read"))?)
    }

    fn jobs(&self) -> Vec<Job> {
        self.manifest.jobs()
    }

    async fn run_job(&self, ctx: &Ctx, key: &str) -> Result<String, HttpError> {
        self.say(ctx, "job", json!({ "key": key }), JOB).await
    }

    async fn on_event(&self, ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        if !self.manifest.events.iter().any(|e| hears(e, name)) {
            return Ok(());
        }
        let more = json!({ "name": name, "data": data });
        self.call(ctx, "event", more, EVENT).await.map(drop)
    }

    fn events(&self) -> Vec<Event> {
        self.manifest.events()
    }

    fn health(&self, _settings: &Settings) -> Health {
        let failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        match failed.0 {
            0..FAILS_OFTEN => Health::Ok,
            _ => Health::Warning(format!("It keeps going wrong: {}.", failed.1)),
        }
    }

    async fn screen(&self, ctx: &Ctx) -> Result<Screen, HttpError> {
        let blocks = self.call(ctx, "screen", Value::Null, PAGE).await?;
        let blocks = serde_json::from_value(blocks);
        let blocks = blocks.map_err(|_| HttpError::internal("its screen can't be read"))?;
        Ok(Screen { blocks })
    }

    // The app looks by itself, so this doesn't depend on whether the plugin is honest.
    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let found = self.shelf.about(email).into_iter();
        Ok(found.map(|(name, data)| Found::new(name, data)).collect())
    }

    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        let erased = self.shelf.erase(email);
        self.shelf.save().await?;
        Ok(erased)
    }
}
