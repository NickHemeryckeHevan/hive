//! Where plugins touch the rest of the app, and the handle the app itself uses.

use std::sync::Arc;
use std::time::{Duration, Instant};

use hive_core::protect::{CspHosts, widen_csp};
use hive_core::{
    App, Blueprint, Body, CompiledApp, HookContext, HttpError, IntoResponse, Method, OrAbort,
    PathParams, RateLimit, Reply, Request, Response, StatusCode, header, http, json, state,
    try_app,
};
use serde::Serialize;
use serde_json::Value;

use crate::panel::Panel;
use crate::plugin::{Consent, Ctx, Event, Need, Settings, Tag, Widget};
use crate::plugin_store::PluginData;
use crate::registry::{Active, reason};

/// Where the public addresses of plugins are.
const PUBLIC: &str = "/_p";
/// So many events in a row, each sent because of the one before, are a circle.
const MOST_STEPS: u8 = 5;
/// Larger pages are sent as they are.
const LARGEST_PAGE: u64 = 4 * 1024 * 1024;

/// The panel, to be found by [`admin`].
pub(crate) struct Shared(pub Arc<Panel>);

/// The admin panel of this app, from a handler, a job or other background work.
#[derive(Clone)]
pub struct AdminHandle {
    pub(crate) app: CompiledApp,
    pub(crate) panel: Arc<Panel>,
}

/// A plugin that is on: see [`AdminHandle::plugins_on`].
#[derive(Debug, Clone)]
pub struct PluginOn {
    pub key: String,
    pub name: String,
    pub needs: Vec<Need>,
    /// What visitors must agree to before their browser loads all of it.
    pub asks: Vec<Consent>,
}

/// The admin panel of this app: `admin().event("order.created", &order)`.
///
/// # Panics
/// Outside a request, a job or a start hook, or when the app has no `Admin`.
pub fn admin() -> AdminHandle {
    let panel = Arc::clone(&state::<Shared>().0);
    let app = try_app().expect("hive::admin() called outside a request or background work");
    AdminHandle { app, panel }
}

impl AdminHandle {
    /// Tell the plugins that something happened. This returns at once: they work in the
    /// background, and what goes wrong there is logged.
    pub fn event(&self, name: impl Into<String>, data: &impl Serialize) {
        self.send(name.into(), data, 0, None);
    }

    /// `from` is the plugin that sends it, which doesn't get it back.
    pub(crate) fn send(&self, name: String, data: &impl Serialize, depth: u8, from: Option<&str>) {
        let active = self.panel.plugins.active();
        if active.is_empty() {
            return;
        }
        if depth > MOST_STEPS {
            return tracing::error!("event {name} was not sent: plugins keep answering each other");
        }
        let name: Arc<str> = name.into();
        let data = match serde_json::to_value(data) {
            Ok(data) => Arc::new(data),
            Err(err) => return tracing::error!("event {name} can't be sent as JSON: {err}"),
        };
        for plugin in active.iter().filter(|p| from != Some(p.key.as_str())) {
            let (name, data) = (Arc::clone(&name), Arc::clone(&data));
            let (plugin, ctx) = (plugin.clone(), self.ctx(plugin, depth));
            self.app.background(async move {
                let work = plugin.plugin.on_event(&ctx, &name, &data);
                work.await.map_err(|err| {
                    let why = reason(&err);
                    HttpError::internal(format!("plugin {}, event {name}: {why}", plugin.key))
                })
            });
        }
    }

    pub(crate) fn ctx(&self, plugin: &Active, depth: u8) -> Ctx {
        Ctx {
            key: plugin.key.clone(),
            settings: Arc::clone(&plugin.settings),
            admin: self.clone(),
            depth,
        }
    }

    /// For a plugin that may be off.
    pub(crate) fn ctx_of(&self, key: &str, settings: Settings) -> Ctx {
        Ctx {
            key: key.to_string(),
            settings: Arc::new(settings),
            admin: self.clone(),
            depth: 0,
        }
    }

    /// The name of the visitor, if they are logged in to the panel. Only in a request.
    pub async fn who(&self) -> Option<String> {
        self.panel.person_here().await.map(|person| person.name)
    }

    /// Whether the visitor may change plugins. Only in a request.
    pub async fn has_full_rights(&self) -> bool {
        self.panel
            .person_here()
            .await
            .is_some_and(|person| person.full)
    }

    /// Where the panel is: `/admin`.
    pub fn url(&self) -> &str {
        &self.panel.url
    }

    /// What the panel keeps, for a copy of the site that must not do real things: without secrets, and
    /// with the plugins off that send something, cost money or need a secret.
    pub fn plugins_for_a_copy(&self) -> PluginData {
        self.panel.plugins.for_a_copy()
    }

    /// The settings of another plugin, if it is on. They may hold secrets: use them, and don't show
    /// them to anyone.
    pub fn settings_of(&self, key: &str) -> Option<Arc<Settings>> {
        let active = self.panel.plugins.active();
        let plugin = active.iter().find(|p| p.key == key)?;
        Some(Arc::clone(&plugin.settings))
    }

    /// The plugins that are on, and what each has to do with people and other services.
    pub fn plugins_on(&self) -> Vec<PluginOn> {
        let active = self.panel.plugins.active();
        let view = active.iter().map(|plugin| {
            let mut asks: Vec<Consent> = plugin.tags.iter().map(|tag| tag.consent).collect();
            asks.extend(plugin.widget.as_ref().map(|widget| widget.consent));
            asks.retain(|consent| *consent != Consent::Necessary);
            asks.sort_unstable();
            asks.dedup();
            PluginOn {
                key: plugin.key.clone(),
                name: plugin.entry.info.name.clone(),
                needs: plugin.entry.needs.clone(),
                asks,
            }
        });
        view.collect()
    }

    /// The events that the app ([`Admin::event`](crate::Admin::event)) and its plugins can send.
    pub fn events(&self) -> Vec<Event> {
        self.panel.events()
    }
}

/// Plugins stay away from the panel and its login page, so a broken one can be switched off, and
/// from the health checks, so maintenance doesn't look like a crash.
fn is_ours(panel: &Panel, ctx: &HookContext) -> bool {
    let path = ctx.path();
    let login = panel.auth.login_url();
    let is_login = login.is_some_and(|url| url.split('?').next() == Some(path));
    let is_health = matches!(ctx.endpoint.as_deref(), Some("health" | "health_ready"));
    path == panel.url || panel.is_inside(path) || is_login || is_health
}

pub(crate) fn register(mut app: App, panel: Arc<Panel>) -> App {
    let mut public = Blueprint::new("hive_plugins").url_prefix(PUBLIC);
    for entry in panel.plugins.entries().iter() {
        for route in &entry.routes {
            let (key, path) = (entry.info.key.clone(), route.path.clone());
            let address = format!("/{key}/{path}");
            let name = format!("{key}/{path} {}", route.method);
            let limit = RateLimit::per_minute(route.per_minute);
            let limit = limit.path(format!("{PUBLIC}{address}"));
            app = app.with(limit.method(route.method.clone()));
            let panel = Arc::clone(&panel);
            let answer = move |req: Request| {
                let (panel, key, path) = (Arc::clone(&panel), key.clone(), path.clone());
                async move {
                    let active = panel.plugins.active();
                    let plugin = active.iter().find(|p| p.key == key).or_404()?;
                    let ctx = admin().ctx(plugin, 0);
                    plugin.plugin.on_route(&ctx, &path, req).await
                }
            };
            public = public.add_route(&address, vec![route.method.clone()], &name, answer);
        }
    }
    let shared = Arc::clone(&panel);
    let public = public.add_route("/browser.json", vec![Method::GET], "browser", move || {
        let panel = Arc::clone(&shared);
        async move { for_browser(&panel) }
    });

    let public = match panel.plugins.can_grow() {
        true => public.add_route(
            "/<key>/<path:rest>",
            vec![Method::GET, Method::POST],
            "uploaded",
            {
                let panel = Arc::clone(&panel);
                move |params: PathParams, req: Request| {
                    let panel = Arc::clone(&panel);
                    async move { uploaded_page(&panel, &params, req).await }
                }
            },
        ),
        false => public,
    };

    let has_jobs =
        panel.plugins.can_grow() || panel.plugins.entries().iter().any(|e| !e.jobs.is_empty());
    let (load, before, after) = (Arc::clone(&panel), Arc::clone(&panel), Arc::clone(&panel));
    let app = app
        .register_blueprint(public)
        .on_start(move |_| {
            let panel = Arc::clone(&load);
            async move { panel.plugins.load().await }
        })
        .before_request(move |ctx| {
            let panel = Arc::clone(&before);
            async move {
                let active = panel.plugins.active();
                if active.is_empty() || is_ours(&panel, &ctx) {
                    return Ok(None);
                }
                let admin = admin();
                for plugin in active.iter() {
                    let ctx = admin.ctx(plugin, 0);
                    if let Some(answer) = plugin.plugin.on_request(&ctx).await? {
                        return Ok(Some(answer));
                    }
                }
                Ok(None)
            }
        })
        .after_request(move |ctx, resp| {
            let panel = Arc::clone(&after);
            async move {
                let active = panel.plugins.active();
                if active.is_empty() || is_ours(&panel, &ctx) {
                    return Ok(resp);
                }
                let resp = with_hosts(resp, &active);
                if !is_page(&ctx, &resp) {
                    return Ok(resp);
                }
                // An error page has no address of its own.
                let own: Vec<Tag> = match resp.status().is_success() {
                    true => active
                        .iter()
                        .flat_map(|p| p.page_tags(ctx.path()))
                        .collect(),
                    false => Vec::new(),
                };
                let tags = active.iter().flat_map(|plugin| plugin.tags.iter());
                let html: String = tags
                    .chain(&own)
                    .filter(|tag| tag.consent == Consent::Necessary)
                    .map(Tag::to_html)
                    .collect();
                match html.is_empty() {
                    true => Ok(resp),
                    false => with_head(resp, &html).await,
                }
            }
        });
    match has_jobs {
        false => app,
        true => app.on_serve(move |app| {
            let admin = AdminHandle {
                app: app.clone(),
                panel: Arc::clone(&panel),
            };
            async move { app.background(keep_working(admin)) }
        }),
    }
}

/// A public address of a plugin that came after the app started.
async fn uploaded_page(panel: &Panel, params: &PathParams, req: Request) -> Reply {
    let (key, path): (String, String) = (params.get("key")?, params.get("rest")?);
    let active = panel.plugins.active();
    // Those of the app itself have routes of their own, with their own limits.
    let theirs = |p: &&Active| p.key == key && p.entry.uploaded;
    let plugin = active.iter().find(theirs).or_404()?;
    let ctx = admin().ctx(plugin, 0);
    plugin.plugin.on_route(&ctx, &path, req).await
}

/// Start the jobs of plugins when it is their time, until the server stops.
async fn keep_working(admin: AdminHandle) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = admin.app.stopping() => return,
            _ = tick.tick() => {}
        }
        for (plugin, job) in admin.panel.plugins.due(Instant::now()) {
            let admin = admin.clone();
            admin.app.clone().background(async move {
                let task = &plugin.entry.jobs[job];
                task.run(&plugin, &admin.ctx(&plugin, 0)).await;
            });
        }
    }
}

/// What the plugins have for the browser, with the consent each part needs.
fn for_browser(panel: &Panel) -> Reply {
    let active = panel.plugins.active();
    let tags: Vec<&Tag> = active.iter().flat_map(|p| p.tags.iter()).collect();
    let widgets: Vec<Value> = active
        .iter()
        .filter_map(|p| {
            let Widget { consent, data } = p.widget.as_ref()?;
            Some(json!({ "plugin": p.key, "consent": consent, "data": data }))
        })
        .collect();
    let resp = json!({ "tags": tags, "widgets": widgets }).into_response();
    Ok(resp.header(header::CACHE_CONTROL, "no-cache"))
}

/// Open the policy of a page for the hosts that the plugins declared.
fn with_hosts(resp: Response, active: &[Active]) -> Response {
    let kind = resp.headers().get(header::CONTENT_TYPE);
    let is_html = kind.is_some_and(|v| v.as_bytes().starts_with(b"text/html"));
    let hosts = active.iter().flat_map(|p| &p.entry.hosts);
    let hosts: Vec<String> = hosts.map(|host| format!("https://{host}")).collect();
    if hosts.is_empty() || !is_html {
        return resp;
    }
    let mut inner = resp.into_inner();
    match inner
        .headers()
        .contains_key(header::CONTENT_SECURITY_POLICY)
    {
        true => widen_csp(inner.headers_mut(), &hosts),
        // `SecurityHeaders` adds its policy later, and reads this then.
        false => {
            inner.extensions_mut().insert(CspHosts(hosts));
        }
    }
    Response::from_inner(inner)
}

/// Whether this is a whole web page that can be changed.
fn is_page(ctx: &HookContext, resp: &Response) -> bool {
    let text = |name| resp.headers().get(name).and_then(|v| v.to_str().ok());
    let size = text(header::CONTENT_LENGTH).and_then(|v| v.parse().ok());
    ctx.method == Method::GET
        && !matches!(
            resp.status(),
            StatusCode::NOT_MODIFIED | StatusCode::PARTIAL_CONTENT
        )
        && text(header::CONTENT_TYPE).is_some_and(|v| v.starts_with("text/html"))
        && !resp.headers().contains_key(header::CONTENT_ENCODING)
        && size.is_none_or(|size: u64| size <= LARGEST_PAGE)
}

/// Put tags at the end of the `<head>`. A page without one stays as it is.
async fn with_head(resp: Response, tags: &str) -> Result<Response, HttpError> {
    let known_size = resp.headers().contains_key(header::CONTENT_LENGTH);
    let (mut parts, body) = resp.into_inner().into_parts();
    let small = body.exact_size().is_some_and(|size| size <= LARGEST_PAGE);
    if !small && !known_size {
        // A stream of unknown length may never end.
        let same = http::Response::from_parts(parts, body);
        return Ok(Response::from_inner(same));
    }
    let page = body.collect_bytes(LARGEST_PAGE as usize).await?;
    let end = page
        .windows(7)
        .position(|w| w.eq_ignore_ascii_case(b"</head>"));
    let body = match end {
        None => Body::from_bytes(page),
        Some(at) => {
            let mut new = Vec::with_capacity(page.len() + tags.len());
            new.extend_from_slice(&page[..at]);
            new.extend_from_slice(tags.as_bytes());
            new.extend_from_slice(&page[at..]);
            if known_size {
                parts
                    .headers
                    .insert(header::CONTENT_LENGTH, new.len().into());
            }
            // Those are about the page without the tags.
            parts.headers.remove(header::ETAG);
            parts.headers.remove(header::LAST_MODIFIED);
            parts.headers.remove(header::ACCEPT_RANGES);
            Body::from(new)
        }
    };
    Ok(Response::from_inner(http::Response::from_parts(
        parts, body,
    )))
}
