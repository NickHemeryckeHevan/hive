use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use http::Method;

use crate::background::Outcome;
use crate::blueprint::{Blueprint, default_endpoint_name};
use crate::context::{Config, TypeMap};
use crate::error::{HiveError, HttpError};
use crate::extract::BoxFuture;
use crate::handler::{Handler, RouteSpec, into_erased, macro_routes_of};
use crate::health::{HealthCheck, RequestLog};
use crate::hooks::{
    AfterHook, BeforeHook, ErrorHandlerFn, TeardownHook, make_after_hook, make_before_hook,
    make_error_handler, make_teardown_hook,
};
use crate::request::HookContext;
use crate::response::{IntoResponse, Response};
use crate::router::{CompiledRoute, CompiledRouter, RouteInfo, RoutePattern, join_paths};

/// Modular plugin/component trait (allows `.with(SessionConfig::...)`, `.with(Templates::...)`, etc.).
pub trait Component {
    fn register(self, app: App) -> App;
}

/// Runs when the app starts; see [`App::on_start`] and [`App::on_serve`].
pub(crate) type StartHook =
    Arc<dyn Fn(CompiledApp) -> BoxFuture<'static, Result<(), HttpError>> + Send + Sync>;

/// Something the `hive` command can ask the app; see [`App::command`].
pub(crate) type AppCommand =
    Arc<dyn Fn(CompiledApp) -> BoxFuture<'static, Result<String, HttpError>> + Send + Sync>;

pub(crate) struct BlueprintHooks {
    pub before: Vec<BeforeHook>,
    pub after: Vec<AfterHook>,
    pub teardown: Vec<TeardownHook>,
    pub error_handlers: HashMap<u16, ErrorHandlerFn>,
}

/// Shared immutable state for a compiled Hive application.
pub struct AppInner {
    pub config: Config,
    pub state: TypeMap,
    pub(crate) router: CompiledRouter,
    pub(crate) first_hooks: Vec<BeforeHook>,
    pub(crate) last_hooks: Vec<AfterHook>,
    pub(crate) start_hooks: Vec<StartHook>,
    pub(crate) serve_hooks: Vec<StartHook>,
    pub(crate) health_checks: Vec<(String, HealthCheck)>,
    pub(crate) commands: HashMap<String, AppCommand>,
    pub(crate) log_requests: bool,
    pub(crate) started: tokio::sync::OnceCell<()>,
    pub(crate) stopping: tokio_util::sync::CancellationToken,
    pub(crate) tasks: tokio_util::task::TaskTracker,
    pub(crate) before_hooks: Vec<BeforeHook>,
    pub(crate) after_hooks: Vec<AfterHook>,
    pub(crate) teardown_hooks: Vec<TeardownHook>,
    pub(crate) error_handlers: HashMap<u16, ErrorHandlerFn>,
    pub(crate) blueprint_hooks: HashMap<String, BlueprintHooks>,
    pub(crate) notes: Vec<String>,
}

/// Builder for a Hive web application (analogous to `Flask(__name__)`).
pub struct App {
    config: Config,
    state: TypeMap,
    routes: Vec<RouteSpec>,
    blueprints: Vec<Blueprint>,
    first_hooks: Vec<BeforeHook>,
    last_hooks: Vec<AfterHook>,
    start_hooks: Vec<StartHook>,
    serve_hooks: Vec<StartHook>,
    health_checks: Vec<(String, HealthCheck)>,
    commands: HashMap<String, AppCommand>,
    before_hooks: Vec<BeforeHook>,
    after_hooks: Vec<AfterHook>,
    teardown_hooks: Vec<TeardownHook>,
    error_handlers: HashMap<u16, ErrorHandlerFn>,
    auto: bool,
    errors: Vec<String>,
    notes: Vec<String>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// A new app, configured from the `HIVE_*` environment variables (`HIVE_DEBUG=1`,
    /// `HIVE_SECRET_KEY=...`; see [`Config::new`] for what Hive reads).
    pub fn new() -> Self {
        Self {
            config: Config::from_env(),
            state: TypeMap::new(),
            routes: Vec::new(),
            blueprints: Vec::new(),
            first_hooks: Vec::new(),
            last_hooks: Vec::new(),
            start_hooks: Vec::new(),
            serve_hooks: Vec::new(),
            health_checks: Vec::new(),
            commands: HashMap::new(),
            before_hooks: Vec::new(),
            after_hooks: Vec::new(),
            teardown_hooks: Vec::new(),
            error_handlers: HashMap::new(),
            auto: true,
            errors: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Turn off self-registration: only routes and hooks added with `.route(...)`,
    /// `.before_request(...)`, … are used. (By default every `#[get]`, `#[before_request]`, …
    /// in the program is added by [`App::build`].)
    pub fn manual_routes(mut self) -> Self {
        self.auto = false;
        self
    }

    /// Replace the configuration. Call this before `.with(...)`: components may read it.
    pub fn config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.config
    }

    pub fn config_ref(&self) -> &Config {
        &self.config
    }

    /// For components: make [`App::build`] fail with this message.
    pub fn fail(mut self, message: impl Into<String>) -> Self {
        self.errors.push(message.into());
        self
    }

    /// For components: log this when the server starts. (While the app is being put together
    /// there may be no logger yet.)
    pub fn note(mut self, message: impl Into<String>) -> Self {
        self.notes.push(message.into());
        self
    }

    /// Attach a shared application state object. Handlers get it with `state::<T>()` or as a
    /// `State<T>` argument.
    pub fn state<T: Send + Sync + 'static>(self, value: T) -> Self {
        self.state.insert(value);
        self
    }

    /// State added so far. Lets a component check for another one it needs.
    pub fn state_ref<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.state.get::<T>()
    }

    /// Register a modular [`Component`] (e.g., sessions, templates, static files).
    pub fn with<C: Component>(self, component: C) -> Self {
        component.register(self)
    }

    /// Add a handler written with a route attribute (`#[get("/")] async fn index()`).
    /// Only needed with [`App::manual_routes`]; otherwise routes register themselves.
    pub fn route<F: 'static>(mut self, _handler: F) -> Self {
        match macro_routes_of::<F>() {
            Ok(specs) => self.routes.extend(specs),
            Err(e) => self.errors.push(e),
        }
        self
    }

    /// Add a ready-made [`RouteSpec`].
    pub fn route_spec(mut self, spec: RouteSpec) -> Self {
        self.routes.push(spec);
        self
    }

    /// Imperatively register a route with explicit HTTP methods and endpoint name.
    pub fn add_route<H, Args>(
        mut self,
        rule: impl Into<String>,
        methods: Vec<Method>,
        endpoint: impl Into<String>,
        handler: H,
    ) -> Self
    where
        H: Handler<Args>,
        Args: Send + Sync + 'static,
    {
        self.routes.push(RouteSpec {
            rule: rule.into(),
            methods,
            endpoint: endpoint.into(),
            handler: into_erased(handler),
            source: None,
            doc: Default::default(),
        });
        self
    }

    pub fn get<H, Args>(self, rule: impl Into<String>, handler: H) -> Self
    where
        H: Handler<Args>,
        Args: Send + Sync + 'static,
    {
        let r = rule.into();
        let ep = default_endpoint_name("get", &r);
        self.add_route(r, vec![Method::GET], ep, handler)
    }

    pub fn post<H, Args>(self, rule: impl Into<String>, handler: H) -> Self
    where
        H: Handler<Args>,
        Args: Send + Sync + 'static,
    {
        let r = rule.into();
        let ep = default_endpoint_name("post", &r);
        self.add_route(r, vec![Method::POST], ep, handler)
    }

    pub fn put<H, Args>(self, rule: impl Into<String>, handler: H) -> Self
    where
        H: Handler<Args>,
        Args: Send + Sync + 'static,
    {
        let r = rule.into();
        let ep = default_endpoint_name("put", &r);
        self.add_route(r, vec![Method::PUT], ep, handler)
    }

    pub fn delete<H, Args>(self, rule: impl Into<String>, handler: H) -> Self
    where
        H: Handler<Args>,
        Args: Send + Sync + 'static,
    {
        let r = rule.into();
        let ep = default_endpoint_name("delete", &r);
        self.add_route(r, vec![Method::DELETE], ep, handler)
    }

    pub fn patch<H, Args>(self, rule: impl Into<String>, handler: H) -> Self
    where
        H: Handler<Args>,
        Args: Send + Sync + 'static,
    {
        let r = rule.into();
        let ep = default_endpoint_name("patch", &r);
        self.add_route(r, vec![Method::PATCH], ep, handler)
    }

    /// Mount a [`Blueprint`] onto the application.
    pub fn register_blueprint(mut self, blueprint: Blueprint) -> Self {
        self.blueprints.push(blueprint);
        self
    }

    /// For components: a hook that runs before all `before_request` hooks, whatever the order in
    /// which things were added. Sessions are not ready yet.
    pub fn first<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Response>, HttpError>> + Send + 'static,
    {
        self.first_hooks.push(make_before_hook(f));
        self
    }

    /// For components: a hook that sees every answer after all `after_request` hooks, also error
    /// pages. These run in the order they were added.
    pub fn last<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext, Response) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Response, HttpError>> + Send + 'static,
    {
        self.last_hooks.push(make_after_hook(f));
        self
    }

    /// Prepare something before the first request, such as filling a cache. If it fails the
    /// server doesn't start. `state::<T>()` works in it. Also runs in tests.
    pub fn on_start<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(CompiledApp) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: Outcome,
    {
        self.start_hooks.push(make_start_hook(f));
        self
    }

    /// Like [`App::on_start`], for work that goes on in the background while serving
    /// ([`CompiledApp::background`]). Does not run with a `TestClient`.
    pub fn on_serve<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(CompiledApp) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: Outcome,
    {
        self.serve_hooks.push(make_start_hook(f));
        self
    }

    /// Something that must work before visitors may come; see [`Health`](crate::Health).
    pub fn health_check<F, Fut>(mut self, name: impl Into<String>, f: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), HttpError>> + Send + 'static,
    {
        let check: HealthCheck = Arc::new(move || Box::pin(f()));
        self.health_checks.push((name.into(), check));
        self
    }

    /// For components: answer `HIVE_COMMAND=name`, which the `hive` command uses to ask the app
    /// something instead of serving.
    pub fn command<F, Fut>(mut self, name: impl Into<String>, f: F) -> Self
    where
        F: Fn(CompiledApp) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String, HttpError>> + Send + 'static,
    {
        let command: AppCommand = Arc::new(move |app| Box::pin(f(app)));
        self.commands.insert(name.into(), command);
        self
    }

    /// Register an app-level `before_request` hook.
    pub fn before_request<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Response>, HttpError>> + Send + 'static,
    {
        self.before_hooks.push(make_before_hook(f));
        self
    }

    /// Register an app-level `after_request` hook (runs in reverse registration order).
    pub fn after_request<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext, Response) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Response, HttpError>> + Send + 'static,
    {
        self.after_hooks.push(make_after_hook(f));
        self
    }

    /// Register an app-level `teardown_request` hook (always runs after response generation).
    pub fn teardown_request<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext, Option<HttpError>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.teardown_hooks.push(make_teardown_hook(f));
        self
    }

    /// Register an app-level error handler for an HTTP status code (e.g., 404, 500), or for
    /// every error without its own handler with status `0`.
    pub fn error_handler<F, Fut, Res>(mut self, status: u16, f: F) -> Self
    where
        F: Fn(HookContext, HttpError) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Res> + Send + 'static,
        Res: IntoResponse,
    {
        self.error_handlers.insert(status, make_error_handler(f));
        self
    }

    /// Compile all routes and blueprints into an immutable [`CompiledApp`].
    pub fn build(mut self) -> Result<CompiledApp, HiveError> {
        collect_errors(&self.blueprints, &mut self.errors);
        if !self.errors.is_empty() {
            return Err(HiveError::Config(self.errors.join("; ")));
        }
        if self.auto {
            self.add_auto_registered()?;
        }

        let mut compiled_routes = Vec::new();
        let mut blueprint_hooks = HashMap::new();

        for spec in self.routes {
            let pattern = RoutePattern::parse(&spec.rule)?;
            compiled_routes.push(CompiledRoute {
                endpoint: spec.endpoint,
                blueprint: None,
                methods: spec.methods,
                pattern,
                handler: spec.handler,
                source: spec.source,
                doc: spec.doc,
            });
        }

        for bp in self.blueprints {
            flatten_blueprint(bp, "", "", &mut compiled_routes, &mut blueprint_hooks)?;
        }

        let router = CompiledRouter::build(compiled_routes)?;

        // Forgotten in `main`, these would silently never run.
        if self.state.get::<crate::auto::JobsEnabled>().is_none()
            && let Some(job) = crate::auto::jobs().next()
        {
            self.notes.push(format!(
                "`{}` is a job, but nothing runs jobs: add `.with(Jobs::new())` to the app",
                job.name
            ));
        }

        Ok(CompiledApp {
            inner: Arc::new(AppInner {
                first_hooks: self.first_hooks,
                last_hooks: self.last_hooks,
                start_hooks: self.start_hooks,
                serve_hooks: self.serve_hooks,
                health_checks: self.health_checks,
                commands: self.commands,
                log_requests: self.state.get::<RequestLog>().is_some(),
                started: Default::default(),
                stopping: Default::default(),
                tasks: Default::default(),
                config: self.config,
                state: self.state,
                router,
                before_hooks: self.before_hooks,
                after_hooks: self.after_hooks,
                teardown_hooks: self.teardown_hooks,
                error_handlers: self.error_handlers,
                blueprint_hooks,
                notes: self.notes,
            }),
        })
    }

    /// Add the routes and hooks written with the attribute macros, skipping routes that were
    /// already added by hand. Blueprint routes go to the registered blueprint of that name.
    fn add_auto_registered(&mut self) -> Result<(), HiveError> {
        let mut taken: HashSet<std::any::TypeId> =
            self.routes.iter().filter_map(|r| r.source).collect();
        collect_sources(&self.blueprints, &mut taken);

        for auto in crate::auto::routes() {
            let spec = (auto.make)();
            if spec.source.is_some_and(|s| taken.contains(&s)) {
                continue;
            }
            match auto.blueprint {
                None => self.routes.push(spec),
                Some(name) => find_blueprint_mut(&mut self.blueprints, "", name)
                    .ok_or_else(|| missing_blueprint(name, &spec.endpoint))?
                    .routes
                    .push(spec),
            }
        }

        for hook in crate::auto::hooks() {
            use crate::auto::AutoHookKind;
            match hook.blueprint {
                None => match &hook.kind {
                    AutoHookKind::Before(make) => self.before_hooks.push(make()),
                    AutoHookKind::After(make) => self.after_hooks.push(make()),
                    AutoHookKind::Teardown(make) => self.teardown_hooks.push(make()),
                    AutoHookKind::Error(code, make) => {
                        self.error_handlers.insert(*code, make());
                    }
                },
                Some(name) => {
                    let bp = find_blueprint_mut(&mut self.blueprints, "", name)
                        .ok_or_else(|| missing_blueprint(name, "a hook"))?;
                    match &hook.kind {
                        AutoHookKind::Before(make) => bp.before_hooks.push(make()),
                        AutoHookKind::After(make) => bp.after_hooks.push(make()),
                        AutoHookKind::Teardown(make) => bp.teardown_hooks.push(make()),
                        AutoHookKind::Error(code, make) => {
                            bp.error_handlers.insert(*code, make());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn make_start_hook<F, Fut>(f: F) -> StartHook
where
    F: Fn(CompiledApp) -> Fut + Send + Sync + 'static,
    Fut: Future + Send + 'static,
    Fut::Output: Outcome,
{
    Arc::new(move |app| {
        let work = f(app);
        Box::pin(async move { work.await.outcome() })
    })
}

fn flatten_blueprint(
    bp: Blueprint,
    parent_name: &str,
    parent_prefix: &str,
    out_routes: &mut Vec<CompiledRoute>,
    out_hooks: &mut HashMap<String, BlueprintHooks>,
) -> Result<(), HiveError> {
    let full_name = if parent_name.is_empty() {
        bp.name
    } else {
        format!("{parent_name}.{}", bp.name)
    };
    let full_prefix = join_paths(parent_prefix, &bp.url_prefix);

    let hooks = BlueprintHooks {
        before: bp.before_hooks,
        after: bp.after_hooks,
        teardown: bp.teardown_hooks,
        error_handlers: bp.error_handlers,
    };
    if out_hooks.insert(full_name.clone(), hooks).is_some() {
        // The hooks of one (a login check!) would silently replace those of the other.
        return Err(HiveError::Route(format!(
            "two blueprints are both named `{full_name}`"
        )));
    }

    for spec in bp.routes {
        let full_rule = join_paths(&full_prefix, &spec.rule);
        let pattern = RoutePattern::parse(&full_rule)?;
        let endpoint = format!("{full_name}.{}", spec.endpoint);
        out_routes.push(CompiledRoute {
            endpoint,
            blueprint: Some(full_name.clone()),
            methods: spec.methods,
            pattern,
            handler: spec.handler,
            source: spec.source,
            doc: spec.doc,
        });
    }

    for child in bp.children {
        flatten_blueprint(child, &full_name, &full_prefix, out_routes, out_hooks)?;
    }

    Ok(())
}

fn collect_errors(bps: &[Blueprint], out: &mut Vec<String>) {
    for bp in bps {
        out.extend(bp.errors.iter().cloned());
        collect_errors(&bp.children, out);
    }
}

fn collect_sources(bps: &[Blueprint], out: &mut HashSet<std::any::TypeId>) {
    for bp in bps {
        out.extend(bp.routes.iter().filter_map(|r| r.source));
        collect_sources(&bp.children, out);
    }
}

/// Find a registered blueprint by its full dotted name (`"api"`, `"admin.users"`).
fn find_blueprint_mut<'a>(
    bps: &'a mut [Blueprint],
    parent: &str,
    want: &str,
) -> Option<&'a mut Blueprint> {
    for bp in bps.iter_mut() {
        let full = if parent.is_empty() {
            bp.name.clone()
        } else {
            format!("{parent}.{}", bp.name)
        };
        if full == want {
            return Some(bp);
        }
        if want.starts_with(&format!("{full}.")) {
            return find_blueprint_mut(&mut bp.children, &full, want);
        }
    }
    None
}

fn missing_blueprint(name: &str, what: &str) -> HiveError {
    HiveError::Route(format!(
        "`{what}` belongs to blueprint `{name}`, but no blueprint with that name is registered \
         (add `.register_blueprint(Blueprint::new(\"{name}\"))`)"
    ))
}

/// Compiled, immutable, cheaply cloneable Hive application ready to serve requests or be tested.
#[derive(Clone)]
pub struct CompiledApp {
    inner: Arc<AppInner>,
}

impl CompiledApp {
    pub(crate) fn from_inner(inner: Arc<AppInner>) -> Self {
        Self { inner }
    }

    /// Run the [`App::on_start`] hooks, once. Serving does this by itself.
    pub async fn start(&self) -> Result<(), HiveError> {
        let run = || async {
            for hook in &self.inner.start_hooks {
                let started = self.scope(hook(self.clone())).await;
                started.map_err(|e| HiveError::Start(e.to_string()))?;
            }
            Ok(())
        };
        self.inner.started.get_or_try_init(run).await.map(|_| ())
    }

    /// Shared state added with [`App::state`].
    pub fn state<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.inner.state.get::<T>()
    }

    pub fn inner(&self) -> &Arc<AppInner> {
        &self.inner
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    /// What components want to say when the server starts; see [`App::note`].
    pub fn notes(&self) -> &[String] {
        &self.inner.notes
    }

    pub fn routes(&self) -> Vec<RouteInfo> {
        self.inner.router.registry().routes().to_vec()
    }

    pub fn url_for(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<String, HttpError> {
        self.inner.router.registry().url_for(endpoint, params)
    }

    /// Format the route table (analogous to `flask routes`).
    pub fn format_routes_table(&self) -> String {
        let routes = self.routes();
        let ep_w = routes
            .iter()
            .map(|r| r.endpoint.len())
            .max()
            .unwrap_or(8)
            .max(8);
        let meth_w = routes
            .iter()
            .map(|r| r.methods.join(", ").len())
            .max()
            .unwrap_or(7)
            .max(7);

        let mut out = String::new();
        out.push_str(&format!(
            "{:<ep_w$}  {:<meth_w$}  Rule\n",
            "Endpoint", "Methods"
        ));
        out.push_str(&format!("{:-<ep_w$}  {:-<meth_w$}  {:-<20}\n", "", "", ""));
        for r in routes {
            out.push_str(&format!(
                "{:<ep_w$}  {:<meth_w$}  {}\n",
                r.endpoint,
                r.methods.join(", "),
                r.rule
            ));
        }
        out
    }
}
