use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use hive_core::{
    App, BoxFuture, Component, Config, FromRequestParts, G, Html, HttpError, RequestParts, UrlFor,
};
use hive_session::Session;
use minijinja::value::Kwargs;
use minijinja::{AutoEscape, Environment, ErrorKind, Value};
use serde::Serialize;

pub use minijinja::{self, context};

type Setup = Arc<dyn Fn(&mut Environment<'static>) + Send + Sync>;

/// Shared template engine stored in Hive's `App` state.
pub struct TemplateEngine {
    env: Environment<'static>,
    source: Templates,
}

impl TemplateEngine {
    pub fn environment(&self) -> &Environment<'static> {
        &self.env
    }

    /// With `DEBUG` on, read the files again for every page so edits show at once.
    fn for_request(&self, debug: bool) -> Result<Cow<'_, Environment<'static>>, HttpError> {
        if !debug || self.source.dir.is_none() {
            return Ok(Cow::Borrowed(&self.env));
        }
        let fresh = self.source.environment().map_err(HttpError::internal)?;
        Ok(Cow::Owned(fresh))
    }
}

/// Modular component configuring MiniJinja templates on a Hive [`App`].
///
/// Register via `App::new().with(Templates::from_dir("templates"))`.
#[derive(Clone, Default)]
pub struct Templates {
    dir: Option<PathBuf>,
    in_memory: Vec<(String, String)>,
    setup: Vec<Setup>,
}

impl Templates {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load templates from a directory. They are read once; with `DEBUG` on, for every page.
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Some(dir.into()),
            ..Self::default()
        }
    }

    /// Add an in-memory template (useful for embedded assets or unit tests).
    pub fn add_template(mut self, name: impl Into<String>, source: impl Into<String>) -> Self {
        self.in_memory.push((name.into(), source.into()));
        self
    }

    /// Change the MiniJinja environment, for instance to add a filter like Flask's
    /// `@app.template_filter`: `.configure(|env| env.add_filter("euro", euro))`.
    pub fn configure(
        mut self,
        setup: impl Fn(&mut Environment<'static>) + Send + Sync + 'static,
    ) -> Self {
        self.setup.push(Arc::new(setup));
        self
    }

    fn environment(&self) -> Result<Environment<'static>, String> {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|name| {
            if name.ends_with(".html") || name.ends_with(".htm") || name.ends_with(".xml") {
                AutoEscape::Html
            } else {
                AutoEscape::None
            }
        });
        if let Some(dir) = &self.dir {
            env.set_loader(minijinja::path_loader(dir));
        }
        for (name, source) in &self.in_memory {
            env.add_template_owned(name.clone(), source.clone())
                .map_err(|e| format!("template '{name}': {e}"))?;
        }
        for setup in &self.setup {
            setup(&mut env);
        }
        Ok(env)
    }
}

impl Component for Templates {
    fn register(self, app: App) -> App {
        match self.environment() {
            Ok(env) => app.state(TemplateEngine { env, source: self }),
            Err(message) => app.fail(message),
        }
    }
}

/// Config values templates must not show by accident.
fn is_secret(key: &str) -> bool {
    ["SECRET", "PASSWORD", "TOKEN", "KEY"]
        .iter()
        .any(|word| key.contains(word))
}

/// Request extractor providing Flask-style `render_template(name, ctx)` with automatic
/// injection of `url_for`, `request`, `g`, `config`, `session`, and `get_flashed_messages`.
#[derive(Clone)]
pub struct RenderContext {
    engine: Arc<TemplateEngine>,
    g: G,
    config: Config,
    url_for: UrlFor,
    session: Option<Session>,
}

impl RenderContext {
    /// Render a Jinja2/MiniJinja template into an [`Html<String>`] response.
    pub fn render_template<S: Serialize>(
        &self,
        template_name: &str,
        user_ctx: S,
    ) -> Result<Html<String>, HttpError> {
        let env = self.engine.for_request(self.config.debug())?;
        let tmpl = env.get_template(template_name).map_err(|e| {
            HttpError::internal(format!("template '{template_name}' load error: {e:#}"))
        })?;

        let mut merged = BTreeMap::<String, Value>::new();

        // Inject the config without its secrets.
        let safe_cfg: BTreeMap<String, serde_json::Value> = self
            .config
            .all()
            .iter()
            .filter(|(k, _)| !is_secret(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        merged.insert("config".into(), Value::from_serialize(&safe_cfg));

        if let Some(req) = hive_core::try_request() {
            merged.insert(
                "request".into(),
                context! {
                    path => req.path(),
                    method => req.method.as_str(),
                    endpoint => req.endpoint.clone(),
                    args => req.args::<BTreeMap<String, String>>().unwrap_or_default(),
                },
            );
        }

        // Inject request-scoped `g`.
        merged.insert("g".into(), Value::from_serialize(self.g.values()));

        // Inject `session` snapshot and `get_flashed_messages()` if session middleware is active.
        let session_opt = self.session.clone();
        if let Some(ref s) = session_opt {
            merged.insert("session".into(), Value::from_serialize(s.snapshot()));
        } else {
            merged.insert(
                "session".into(),
                Value::from_serialize(BTreeMap::<String, String>::new()),
            );
        }

        let session_for_fn = session_opt.clone();
        merged.insert(
            "get_flashed_messages".into(),
            Value::from_function(move || -> Value {
                if let Some(ref s) = session_for_fn {
                    Value::from_serialize(s.take_flashed_messages())
                } else {
                    Value::from_serialize(Vec::<hive_session::FlashMessage>::new())
                }
            }),
        );

        // Inject `url_for(endpoint, key=val, ...)`.
        let url_for_ref = self.url_for.clone();
        merged.insert(
            "url_for".into(),
            Value::from_function(
                move |endpoint: String, kwargs: Kwargs| -> Result<Value, minijinja::Error> {
                    let mut pairs: Vec<(String, String)> = Vec::new();
                    for key in kwargs.args() {
                        let val: Value = kwargs.get(key)?;
                        pairs.push((key.to_string(), val.to_string()));
                    }
                    let borrowed: Vec<(&str, &str)> = pairs
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let url = url_for_ref.build(&endpoint, &borrowed).map_err(|e| {
                        minijinja::Error::new(ErrorKind::InvalidOperation, e.message)
                    })?;
                    // Escape HTML special characters while preserving clean `/` path separators.
                    let safe = url
                        .replace('&', "&amp;")
                        .replace('"', "&quot;")
                        .replace('\'', "&#x27;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;");
                    Ok(Value::from_safe_string(safe))
                },
            ),
        );

        // Merge caller-supplied template variables (caller keys take precedence).
        let user_val = Value::from_serialize(&user_ctx);
        if let Ok(iter) = user_val.try_iter() {
            for key in iter {
                if let Some(k_str) = key.as_str()
                    && let Ok(v) = user_val.get_item(&key)
                {
                    merged.insert(k_str.to_string(), v);
                }
            }
        }

        let rendered = tmpl.render(Value::from(merged)).map_err(|e| {
            HttpError::internal(format!("template '{template_name}' render error: {e:#}"))
        })?;

        Ok(Html(rendered))
    }
}

impl RenderContext {
    /// The render context of the current request (see `hive::request()`).
    pub fn current() -> Result<Self, HttpError> {
        let ctx = hive_core::try_request()
            .ok_or_else(|| HttpError::internal("render_template() called outside a request"))?;
        let engine = ctx.state::<TemplateEngine>().ok_or_else(|| {
            HttpError::internal(
                "Templates component not registered; add `.with(Templates::from_dir(...))` to App",
            )
        })?;
        Ok(RenderContext {
            engine,
            g: ctx.g.clone(),
            config: ctx.app.config.clone(),
            url_for: UrlFor(ctx.app_router_registry()),
            session: ctx.extensions.get::<Session>().map(|s| (*s).clone()),
        })
    }
}

/// Render a template for the current request, like Flask's `render_template()`.
/// The [`render_template!`] macro is the short form.
pub fn render_template<S: Serialize>(name: &str, ctx: S) -> Result<Html<String>, HttpError> {
    RenderContext::current()?.render_template(name, ctx)
}

/// `render_template!("index.html", title = "Home", user)`.
///
/// Ends with `?`: a missing or broken template becomes a 500 in a handler returning `Reply`.
/// Call [`render_template()`] to handle the error yourself.
#[macro_export]
macro_rules! render_template {
    ($name:expr $(, $key:ident $(= $val:expr)?)* $(,)?) => {
        $crate::render_template($name, $crate::context! { $($key $(=> $val)?),* })?
    };
}

impl FromRequestParts for RenderContext {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let engine = parts.state::<TemplateEngine>();
        let g = parts.g.clone();
        let config = parts.app.config.clone();
        let url_for = parts.url_for();
        let session = parts.extensions.get::<Session>().map(|s| (*s).clone());

        Box::pin(async move {
            let engine = engine.ok_or_else(|| {
                HttpError::internal(
                    "Templates component not registered; add `.with(Templates::from_dir(...))` to App",
                )
            })?;
            Ok(RenderContext {
                engine,
                g,
                config,
                url_for,
                session,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hive_core::{Body, Method, StatusCode};
    use hive_session::SessionConfig;

    #[tokio::test]
    async fn renders_template_with_url_for_g_and_flashes() {
        let templates = Templates::new().add_template(
            "home.html",
            "<h1>{{ title }}</h1><a href=\"{{ url_for('user_detail', id=7) }}\">u</a><p>{{ g.note }}</p>{% for f in get_flashed_messages() %}[{{ f.category }}:{{ f.message }}]{% endfor %}",
        );

        let app = App::new()
            .with(SessionConfig::new("test-secret"))
            .with(templates)
            .add_route(
                "/users/<int:id>",
                vec![Method::GET],
                "user_detail",
                || async { "ok" },
            )
            .add_route(
                "/",
                vec![Method::GET],
                "home",
                |g: G, session: Session, ctx: RenderContext| async move {
                    g.set_str("note", "hello-g");
                    session.flash("info", "saved");
                    ctx.render_template("home.html", context! { title => "Hive" })
                },
            )
            .build()
            .unwrap();

        let req = http::Request::builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .unwrap();
        let resp = app.handle_http_request(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect_bytes(1024 * 1024).await.unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert_eq!(
            html,
            "<h1>Hive</h1><a href=\"/users/7\">u</a><p>hello-g</p>[info:saved]"
        );
    }
}
