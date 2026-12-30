//! An admin panel like Django's: list, search, filter, add, change and delete items of your own
//! types. Opt in with the `hive` feature `admin`:
//!
//! ```ignore
//! #[derive(Clone, Serialize, Deserialize, AdminModel)]
//! struct Task {
//!     id: i64,
//!     title: String,
//!     done: bool,
//! }
//!
//! App::new()
//!     .with(SessionConfig::default())
//!     .with(Admin::new().model::<Task>(db)) // at /admin/
//! ```
//!
//! The first screen shows a cell for everything there is to manage. Hive draws the panel itself
//! ([`Front::Static`]) or leaves that to a frontend of your own ([`Front::App`]). Extra features
//! are [`Plugin`]s, which people switch on in the panel.
//!
//! Hive has no database of its own: an [`AdminStore`] connects the panel to yours.
//! People log in as `HIVE_ADMIN_USER` (normally `admin`) with `HIVE_ADMIN_PASSWORD`, or with your
//! own accounts: see [`Admin::login_with`] and [`Admin::guard`].

mod api;
mod auth;
mod cells;
mod front;
mod hooks;
mod journal;
mod model;
/// For plugins that send requests to other servers. This is not a stable part of Hive.
#[cfg(feature = "outside")]
#[doc(hidden)]
pub mod outside;
mod pages;
mod panel;
mod plugin;
mod plugin_store;
pub mod plugins;
mod registry;
mod store;
mod time;
mod undo;
#[cfg(feature = "uploads")]
mod uploads;

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use hive_core::{App, Blueprint, Component, HttpError, header};
use hive_session::SessionConfig;

use auth::{Access, Auth, FullRights};
pub use cells::Cell;
use cells::MOST_CELLS;
pub use front::Front;
pub use hooks::{AdminHandle, PluginOn, admin};
pub use model::{AdminModel, Field, Kind, Look, ModelMeta};
pub use plugin::{
    Consent, Ctx, Event, Found, Head, Health, Job, Need, Plugin, PluginInfo, Route, Screen,
    Setting, Settings, Widget, Wrong,
};
pub use plugin_store::{
    Approval, JsonFile, PluginChange, PluginData, PluginState, PluginStore, PluginVersion,
    SignedIn, UploadedPlugin,
};
pub use store::{AdminStore, ComesBack, ListQuery, MemoryTable, Page};
#[cfg(feature = "uploads")]
pub use uploads::Uploads;

/// Addresses inside the panel that a model can't have.
const RESERVED: &[&str] = &["login", "logout", "admin.css"];

struct Model {
    slug: String,
    meta: ModelMeta,
    look: Look,
    icon: String,
    store: Box<dyn store::Resource>,
}

/// The admin panel. Register it after the sessions: `.with(SessionConfig::default())`.
pub struct Admin {
    title: String,
    url: String,
    per_page: usize,
    access: Access,
    full_rights: Option<FullRights>,
    front: Front,
    models: Vec<Model>,
    cells: Vec<Cell>,
    plugins: Vec<registry::Entry>,
    events: Vec<Event>,
    plugin_store: Option<Box<dyn plugin_store::AnyStore>>,
    #[cfg(feature = "uploads")]
    uploads: Option<Uploads>,
}

impl Default for Admin {
    fn default() -> Self {
        Self::new()
    }
}

impl Admin {
    pub fn new() -> Self {
        Self {
            title: "Admin".to_string(),
            url: "/admin".to_string(),
            per_page: 50,
            access: Access::Config,
            full_rights: None,
            front: Front::Static,
            models: Vec::new(),
            cells: Vec::new(),
            plugins: Vec::new(),
            events: Vec::new(),
            plugin_store: None,
            #[cfg(feature = "uploads")]
            uploads: None,
        }
    }

    /// Name at the top of every page.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Where the panel lives, `/admin` by default.
    pub fn at(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    /// Items per page in lists, 50 by default.
    pub fn per_page(mut self, items: usize) -> Self {
        self.per_page = items.max(1);
        self
    }

    /// Show a model: `.model::<Task>(db.clone())`.
    pub fn model<T: AdminModel>(mut self, store: impl AdminStore<T>) -> Self {
        let (meta, look) = (T::meta(), T::look());
        let guess = || cells::guess_icon(&meta.plural).to_string();
        self.models.push(Model {
            slug: meta.slug(),
            icon: look.icon.clone().unwrap_or_else(guess),
            look,
            meta,
            store: Box::new(store::Typed::new(store)),
        });
        self
    }

    /// A cell of your own, next to the models: `.cell(Cell::new("reports", "Reports").url("/reports"))`.
    pub fn cell(mut self, cell: Cell) -> Self {
        self.cells.push(cell);
        self
    }

    /// Who draws the panel; [`Front::Static`] unless you choose your own frontend.
    pub fn front(mut self, front: Front) -> Self {
        self.front = front;
        self
    }

    /// Offer a plugin in the plugin store: `.plugin(Redirects::new())`. It is off until someone
    /// switches it on. See [`plugins`] for the ones that come with Hive.
    pub fn plugin(mut self, plugin: impl Plugin) -> Self {
        self.plugins.push(registry::Entry::new(plugin));
        self
    }

    /// Let people with [full rights](Self::full_rights) upload plugins, which run in a sandbox.
    /// See [`Uploads`].
    #[cfg(feature = "uploads")]
    pub fn uploads(mut self, uploads: Uploads) -> Self {
        self.uploads = Some(uploads);
        self
    }

    /// An event the app sends with `admin().event("order.created", &order)`. Events work without
    /// this; it is for lists to choose from: `.event("order.created", "Someone ordered")`.
    pub fn event(mut self, name: impl Into<String>, about: impl Into<String>) -> Self {
        self.events.push(Event::new(name, about));
        self
    }

    /// Where the settings of plugins are kept. Normally a file: the config value
    /// `ADMIN_PLUGINS_FILE`, or else `data/admin-plugins.json`.
    pub fn plugin_store(mut self, store: impl PluginStore) -> Self {
        self.plugin_store = Some(Box::new(store));
        self
    }

    /// Who may change plugins, by name: `.full_rights(|name| async move { name == "lena" })`.
    /// Without this everyone in the panel may. The others don't see the plugin store.
    pub fn full_rights<F, Fut>(mut self, has: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.full_rights = Some(Arc::new(move |name| Box::pin(has(name))));
        self
    }

    /// Use the panel's login page with your own accounts:
    /// `.login_with(|name, password| async move { check(name, password).await })`.
    ///
    /// Only say yes to people who may change everything in the panel.
    pub fn login_with<F, Fut>(mut self, check: F) -> Self
    where
        F: Fn(String, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<bool, HttpError>> + Send + 'static,
    {
        self.access = Access::Login(Arc::new(move |name, password| {
            Box::pin(check(name, password))
        }));
        self
    }

    /// Use your own login page. `allow` runs for every page of the panel and gives the name of
    /// the current visitor if they may use it; others are sent to `login_url`:
    /// `.guard("/login", || async { session().get_str("staff") })`.
    pub fn guard<F, Fut>(mut self, login_url: impl Into<String>, allow: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Option<String>> + Send + 'static,
    {
        self.access = Access::Guard {
            login_url: login_url.into(),
            allow: Arc::new(move || Box::pin(allow())),
        };
        self
    }
}

impl Admin {
    /// What is wrong with the way the panel was put together.
    fn mistake(&self, url: &str) -> Option<String> {
        if url == "/" {
            return Some("the admin panel needs an address of its own, like `/admin`".to_string());
        }
        let has_api = matches!(self.front, Front::App { .. });
        let mut slugs = HashSet::new();
        for model in &self.models {
            let slug = model.slug.as_str();
            let reserved = RESERVED.contains(&slug) || (has_api && slug == "api");
            if slug.is_empty() || reserved {
                return Some(format!(
                    "the admin panel can't use the name `{0}`; give `{1}` another with \
                     #[admin(plural = \"...\")]",
                    model.meta.plural, model.meta.name
                ));
            }
            if !slugs.insert(slug) {
                return Some(format!(
                    "two admin models are both called `{0}`; give one another name with \
                     #[admin(plural = \"...\")]",
                    model.meta.plural
                ));
            }
        }
        let mut plugins = HashSet::new();
        for entry in &self.plugins {
            let key = entry.info.key.as_str();
            if !is_key(key) {
                return Some(format!(
                    "`{key}` can't be the key of a plugin: use a-z, 0-9 and `-`"
                ));
            }
            if !plugins.insert(key) {
                return Some(format!("two plugins both have the key `{key}`"));
            }
            if let Some(mistake) = plugin_mistake(entry) {
                return Some(format!("plugin `{key}`: {mistake}"));
            }
            if entry.info.screen.is_some() && !slugs.insert(key) {
                return Some(format!(
                    "the screen of plugin `{key}` has the name of a model"
                ));
            }
        }
        for cell in &self.cells {
            let key = cell.key.as_str();
            if !is_key(key) {
                return Some(format!(
                    "`{key}` can't be the key of a cell: use a-z, 0-9 and `-`"
                ));
            }
            if !slugs.insert(key) {
                return Some(format!("two cells of the admin panel are called `{key}`"));
            }
            if cell.url.is_none() && !has_api {
                return Some(format!(
                    "the cell `{key}` leads nowhere: give it a `.url(\"/...\")`, or use `Front::App` \
                     and register a screen for it there"
                ));
            }
        }
        let icons = cells::icons();
        let used = (self.models.iter().map(|m| &m.icon))
            .chain(self.cells.iter().map(|c| &c.icon))
            .chain(self.plugins.iter().map(|p| &p.info.icon));
        for icon in used {
            if !icons.contains_key(icon) {
                let known: Vec<&str> = icons.keys().map(String::as_str).collect();
                let known = known.join(", ");
                return Some(format!(
                    "the admin panel has no icon `{icon}`; choose from {known}"
                ));
            }
        }
        None
    }
}

/// What is wrong with what a plugin says about itself.
fn plugin_mistake(entry: &registry::Entry) -> Option<String> {
    if let Some(host) = entry.hosts.iter().find(|host| !plugin::is_host(host)) {
        return Some(format!(
            "`{host}` is not a host; write it as `widget.example.com` or `*.example.com`"
        ));
    }
    let mut seen = HashSet::new();
    let settings = entry.info.settings.iter().map(|s| ("setting", &s.key));
    let jobs = entry.jobs.iter().map(|task| ("job", &task.job.key));
    for (kind, key) in settings.chain(jobs) {
        if key.is_empty() || key.starts_with('_') {
            return Some(format!("a {kind} can't have the key `{key}`"));
        }
        if !seen.insert((kind, key)) {
            return Some(format!("two of its {kind}s have the key `{key}`"));
        }
    }
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    let routes = entry.routes.iter().map(|route| &route.path);
    let wrong = routes.into_iter().find(|path| {
        path.is_empty() || path.starts_with('/') || path.contains("..") || !path.chars().all(fits)
    });
    wrong.map(|path| format!("`{path}` can't be an address; write it as `feed.xml`"))
}

/// Safe in an address, a file and a class name.
fn is_key(key: &str) -> bool {
    let fits = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !key.is_empty() && key.chars().all(fits)
}

impl Component for Admin {
    fn register(self, app: App) -> App {
        let Some(sessions) = app.state_ref::<SessionConfig>() else {
            return app.fail("the admin panel needs sessions: add `.with(SessionConfig::default())` before `.with(Admin::new())`");
        };
        let url = format!("/{}", self.url.trim_matches('/'));
        if let Some(mistake) = self.mistake(&url) {
            return app.fail(mistake);
        }
        let config = app.config_ref();
        let secret = sessions.secret_key.clone();
        let auth = match Auth::new(self.access, self.full_rights, config, secret) {
            Ok(auth) => auth,
            Err(message) => return app.fail(message),
        };
        #[cfg(feature = "sign-in")]
        let app = match self
            .plugins
            .iter()
            .any(|p| matches!(p.built_in, registry::BuiltIn::SignIn(_)))
            && auth.login_url().is_some()
        {
            true => app.note("the plugin SignIn does nothing: this app has its own login page"),
            false => app,
        };
        let config = app.config_ref();
        let store = self.plugin_store.unwrap_or_else(|| {
            let file = config.get("ADMIN_PLUGINS_FILE").and_then(|v| v.as_str());
            Box::new(JsonFile::new(file.unwrap_or("data/admin-plugins.json")))
        });
        let mut app = match &auth.note {
            Some(note) => app.note(note),
            None => app,
        };
        // With the ones for plugins, the account and the cell in the middle.
        if self.models.len() + self.cells.len() + self.plugins.len() + 3 > MOST_CELLS {
            app = app.note(format!(
                "the admin panel shows at most {MOST_CELLS} cells; the last models and plugins \
                 are left out"
            ));
        }
        #[cfg(feature = "uploads")]
        let library = self.uploads.map(|uploads| {
            let models = self.models.iter().map(|m| m.slug.as_str());
            let cells = self.cells.iter().map(|c| c.key.as_str());
            let plugins = self.plugins.iter().map(|p| p.info.key.as_str());
            let reserved = RESERVED.iter().copied().chain(["api", "browser"]);
            let taken = models.chain(cells).chain(plugins).chain(reserved);
            uploads::Library::new(uploads, taken.map(str::to_string).collect())
        });
        #[cfg_attr(not(feature = "uploads"), expect(unused_mut))]
        let mut plugins = registry::Registry::new(self.plugins, self.events, store);
        #[cfg(feature = "uploads")]
        {
            plugins.library = library;
        }
        let panel = Arc::new(panel::Panel {
            title: self.title,
            url: url.clone(),
            per_page: self.per_page,
            models: self.models,
            own_cells: self.cells,
            plugins,
            auth,
        });
        let blueprint = Blueprint::new("hive_admin").url_prefix(url);
        let blueprint = match self.front.add_routes(blueprint, &panel) {
            Ok(blueprint) => blueprint,
            Err(message) => return app.fail(message),
        };
        let policies = [false, true].map(|tool| self.front.content_security_policy(tool));
        let tools = format!("{}{}", panel.url, front::TOOL);
        let blueprint = blueprint.after_request(move |ctx, resp| {
            // Pages of plugins are shown inside those of the panel; nothing else may be.
            let tool = ctx.path().starts_with(&tools);
            let (policy, frames) = match tool {
                true => (policies[1], "SAMEORIGIN"),
                false => (policies[0], "DENY"),
            };
            async move {
                let cached = resp.headers().contains_key(header::CACHE_CONTROL);
                let resp = resp
                    .header(header::CONTENT_SECURITY_POLICY, policy)
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                    .header(header::X_FRAME_OPTIONS, frames)
                    .header(header::REFERRER_POLICY, "same-origin");
                Ok(match cached {
                    true => resp,
                    false => resp.header(header::CACHE_CONTROL, "no-store"),
                })
            }
        });
        let app = app
            .state(hooks::Shared(Arc::clone(&panel)))
            .register_blueprint(blueprint);
        match panel.plugins.entries().is_empty() && !panel.plugins.can_grow() {
            true => app,
            false => hooks::register(app, panel),
        }
    }
}
