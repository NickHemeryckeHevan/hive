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
//! Hive has no database of its own: an [`AdminStore`] connects the panel to yours.
//! People log in as `HIVE_ADMIN_USER` (normally `admin`) with `HIVE_ADMIN_PASSWORD`, or with your
//! own accounts: see [`Admin::login_with`] and [`Admin::guard`].

mod auth;
mod model;
mod pages;
mod store;

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use hive_core::{App, Component, HttpError};
use hive_session::SessionConfig;

use auth::{Access, Auth};
pub use model::{AdminModel, Field, Kind, ModelMeta};
pub use store::{AdminStore, ListQuery, MemoryTable, Page};

/// Addresses inside the panel that a model can't have.
const RESERVED: &[&str] = &["login", "logout", "admin.css"];

struct Model {
    slug: String,
    meta: ModelMeta,
    store: Box<dyn store::Resource>,
}

/// The admin panel. Register it after the sessions: `.with(SessionConfig::default())`.
pub struct Admin {
    title: String,
    url: String,
    per_page: usize,
    access: Access,
    models: Vec<Model>,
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
            models: Vec::new(),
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
        let meta = T::meta();
        self.models.push(Model {
            slug: meta.slug(),
            meta,
            store: Box::new(store::Typed::new(store)),
        });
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

impl Component for Admin {
    fn register(self, app: App) -> App {
        let Some(sessions) = app.state_ref::<SessionConfig>() else {
            return app.fail("the admin panel needs sessions: add `.with(SessionConfig::default())` before `.with(Admin::new())`");
        };
        let url = format!("/{}", self.url.trim_matches('/'));
        if url == "/" {
            return app.fail("the admin panel needs an address of its own, like `/admin`");
        }
        let mut slugs = HashSet::new();
        for model in &self.models {
            if model.slug.is_empty() || RESERVED.contains(&model.slug.as_str()) {
                return app.fail(format!(
                    "the admin panel can't use the name `{0}`; give `{1}` another with \
                     #[admin(plural = \"...\")]",
                    model.meta.plural, model.meta.name
                ));
            }
            if !slugs.insert(&model.slug) {
                return app.fail(format!(
                    "two admin models are both called `{0}`; give one another name with \
                     #[admin(plural = \"...\")]",
                    model.meta.plural
                ));
            }
        }
        let auth = match Auth::new(self.access, app.config_ref(), sessions.secret_key.clone()) {
            Ok(auth) => auth,
            Err(message) => return app.fail(message),
        };
        let app = match &auth.note {
            Some(note) => app.note(note),
            None => app,
        };
        match pages::Panel::new(self.title, url, self.per_page, self.models, auth) {
            Ok(panel) => app.register_blueprint(pages::blueprint(Arc::new(panel))),
            Err(message) => app.fail(message),
        }
    }
}
