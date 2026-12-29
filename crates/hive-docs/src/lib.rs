//! Documentation that can't get out of date: made from the handlers themselves.
//!
//! - `/docs/` shows every route and lets you try it;
//! - `/docs/openapi.json` is the same for other tools (OpenAPI 3.1);
//! - `/docs/client.ts` is a TypeScript client with all types, also written by `hive types`.

mod openapi;
mod typescript;

use hive_core::{
    App, CompiledApp, Component, Html, HttpError, IntoResponse, Method, Response, try_app,
};

pub use openapi::openapi;
pub use typescript::client;

/// Adds the API docs:
///
/// ```ignore
/// App::new().with(ApiDocs::new().title("Shop API").only("/api"))
/// ```
///
/// They are only there with `DEBUG` on, unless you make them [`public`](Self::public).
#[derive(Debug, Clone)]
pub struct ApiDocs {
    pub(crate) title: String,
    pub(crate) version: String,
    pub(crate) only: Vec<String>,
    path: String,
    public: bool,
}

impl Default for ApiDocs {
    fn default() -> Self {
        Self::new()
    }
}

impl ApiDocs {
    pub fn new() -> Self {
        Self {
            title: "API".into(),
            version: "1".into(),
            only: Vec::new(),
            path: "/docs".into(),
            public: false,
        }
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Only show routes below this path. Can be used several times.
    pub fn only(mut self, path: impl Into<String>) -> Self {
        self.only.push(path.into());
        self
    }

    /// Where the docs are, instead of `/docs`.
    pub fn at(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Show the docs in production too, to everyone.
    pub fn public(mut self) -> Self {
        self.public = true;
        self
    }
}

impl Component for ApiDocs {
    fn register(self, app: App) -> App {
        let path = self.path.trim_end_matches('/').to_string();
        let app = app
            .state(self.clone())
            .command("types", |app| async move { client_of(&app) })
            .command("openapi", |app| async move { openapi_of(&app) })
            .on_serve(|app| async move { keep_types_fresh(&app) });
        if !self.public && !app.config_ref().debug() {
            return app;
        }
        let page = |rule: &str, name: &str, app: App, answer: fn(&CompiledApp) -> Reply| {
            app.add_route(
                format!("{path}{rule}"),
                vec![Method::GET],
                name,
                move || async move {
                    let app = try_app().ok_or_else(|| HttpError::internal("no app"))?;
                    answer(&app).map(|resp| resp.header("cache-control", "no-cache"))
                },
            )
        };
        let app = page("/", "docs", app, |app| {
            let title = docs_of(app)?.title.clone();
            let html = include_str!("../page/index.html");
            Ok(Html(html.replace("{{title}}", &escape(&title))).into_response())
        });
        let app = page("/docs.css", "docs_css", app, |_| {
            Ok(include_str!("../page/docs.css")
                .into_response()
                .header("content-type", "text/css; charset=utf-8"))
        });
        let app = page("/docs.js", "docs_js", app, |_| {
            Ok(include_str!("../page/docs.js")
                .into_response()
                .header("content-type", "text/javascript; charset=utf-8"))
        });
        let app = page("/openapi.json", "docs_openapi", app, |app| {
            Ok(openapi_of(app)?
                .into_response()
                .header("content-type", "application/json"))
        });
        page("/client.ts", "docs_client", app, |app| {
            Ok(client_of(app)?.into_response())
        })
    }
}

type Reply = Result<Response, HttpError>;

fn docs_of(app: &CompiledApp) -> Result<std::sync::Arc<ApiDocs>, HttpError> {
    app.state::<ApiDocs>()
        .ok_or_else(|| HttpError::internal("add `.with(ApiDocs::new())` to the app"))
}

fn openapi_of(app: &CompiledApp) -> Result<String, HttpError> {
    Ok(serde_json::to_string_pretty(&openapi(
        app,
        &*docs_of(app)?,
    ))?)
}

fn client_of(app: &CompiledApp) -> Result<String, HttpError> {
    Ok(client(&openapi(app, &*docs_of(app)?)))
}

/// `hive run --debug --types web/src/api.ts` restarts the app after every change; it then writes
/// the client, but only if it differs, so the frontend isn't rebuilt for nothing.
fn keep_types_fresh(app: &CompiledApp) -> Result<(), HttpError> {
    let Some(file) = std::env::var_os("HIVE_TYPES_FILE") else {
        return Ok(());
    };
    let new = client_of(app)?;
    if std::fs::read_to_string(&file).ok().as_deref() != Some(&new) {
        std::fs::write(&file, new)?;
        tracing::info!("wrote {}", file.to_string_lossy());
    }
    Ok(())
}

fn escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}
