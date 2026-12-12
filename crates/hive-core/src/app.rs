use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use http::{Method, StatusCode};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use tokio::net::{TcpListener, ToSocketAddrs};
use tracing::{error, info};

use crate::blueprint::{Blueprint, default_endpoint_name};
use crate::context::{Config, Cookies, G, TypeMap};
use crate::error::{HiveError, HttpError};
use crate::handler::{Handler, IntoRouteSpec, RouteSpec, into_erased};
use crate::hooks::{
    AfterHook, BeforeHook, ErrorHandlerFn, TeardownHook, make_after_hook, make_before_hook,
    make_error_handler, make_teardown_hook,
};
use crate::request::{HookContext, Request, RequestParts};
use crate::response::{Body, IntoResponse, Response};
use crate::router::{
    CompiledRoute, CompiledRouter, MatchOutcome, RouteInfo, RoutePattern, join_paths,
};

/// Modular plugin/component trait (allows `.with(SessionConfig::...)`, `.with(Templates::...)`, etc.).
pub trait Component {
    fn register(self, app: App) -> App;
}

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
    pub(crate) before_hooks: Vec<BeforeHook>,
    pub(crate) after_hooks: Vec<AfterHook>,
    pub(crate) teardown_hooks: Vec<TeardownHook>,
    pub(crate) error_handlers: HashMap<u16, ErrorHandlerFn>,
    pub(crate) blueprint_hooks: HashMap<String, BlueprintHooks>,
}

/// Builder for a Hive web application (analogous to `Flask(__name__)`).
pub struct App {
    config: Config,
    state: TypeMap,
    routes: Vec<RouteSpec>,
    blueprints: Vec<Blueprint>,
    before_hooks: Vec<BeforeHook>,
    after_hooks: Vec<AfterHook>,
    teardown_hooks: Vec<TeardownHook>,
    error_handlers: HashMap<u16, ErrorHandlerFn>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            config: Config::new(),
            state: TypeMap::new(),
            routes: Vec::new(),
            blueprints: Vec::new(),
            before_hooks: Vec::new(),
            after_hooks: Vec::new(),
            teardown_hooks: Vec::new(),
            error_handlers: HashMap::new(),
        }
    }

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

    /// Attach a shared application state object (extractable via `State<T>`).
    pub fn state<T: Send + Sync + 'static>(self, value: T) -> Self {
        self.state.insert(value);
        self
    }

    /// Register a modular [`Component`] (e.g., sessions, templates, static files).
    pub fn with<C: Component>(self, component: C) -> Self {
        component.register(self)
    }

    /// Register a proc-macro annotated route handler (e.g., `#[get("/")]`).
    pub fn route(mut self, spec: impl IntoRouteSpec) -> Self {
        self.routes.push(spec.into_route_spec());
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

    /// Register an app-level error handler for an HTTP status code (e.g., 404, 500).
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
    pub fn build(self) -> Result<CompiledApp, HiveError> {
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
            });
        }

        for bp in self.blueprints {
            flatten_blueprint(bp, "", "", &mut compiled_routes, &mut blueprint_hooks)?;
        }

        let router = CompiledRouter::build(compiled_routes)?;

        Ok(CompiledApp {
            inner: Arc::new(AppInner {
                config: self.config,
                state: self.state,
                router,
                before_hooks: self.before_hooks,
                after_hooks: self.after_hooks,
                teardown_hooks: self.teardown_hooks,
                error_handlers: self.error_handlers,
                blueprint_hooks,
            }),
        })
    }

    /// Compile and run the Hyper HTTP server on `addr` with graceful shutdown.
    pub async fn run(self, addr: impl ToSocketAddrs) -> Result<(), HiveError> {
        let compiled = self.build()?;
        compiled.serve(addr).await
    }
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

    out_hooks.insert(
        full_name.clone(),
        BlueprintHooks {
            before: bp.before_hooks,
            after: bp.after_hooks,
            teardown: bp.teardown_hooks,
            error_handlers: bp.error_handlers,
        },
    );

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
        });
    }

    for child in bp.children {
        flatten_blueprint(child, &full_name, &full_prefix, out_routes, out_hooks)?;
    }

    Ok(())
}

/// Compiled, immutable, cheaply cloneable Hive application ready to serve requests or be tested.
#[derive(Clone)]
pub struct CompiledApp {
    inner: Arc<AppInner>,
}

impl CompiledApp {
    pub fn inner(&self) -> &Arc<AppInner> {
        &self.inner
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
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
        out.push_str(&format!(
            "{:-<ep_w$}  {:-<meth_w$}  {:-<20}\n",
            "", "", ""
        ));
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

    /// Execute the full Flask-inspired request lifecycle on an [`http::Request<Body>`].
    pub async fn handle_http_request(&self, req: http::Request<Body>) -> Response {
        let (http_parts, body) = req.into_parts();
        let cookies = Cookies::from_headers(&http_parts.headers);
        let g = G::new();
        let extensions = TypeMap::new();
        let is_head = http_parts.method == Method::HEAD;

        let outcome = self
            .inner
            .router
            .match_request(&http_parts.method, http_parts.uri.path());

        let (endpoint, blueprint, path_params, matched_handler, route_error) = match outcome {
            MatchOutcome::Matched {
                endpoint,
                blueprint,
                handler,
                params,
            } => (Some(endpoint), blueprint, params, Some(handler), None),
            MatchOutcome::MethodNotAllowed { allowed, blueprint } => {
                let refs: Vec<&str> = allowed.iter().map(String::as_str).collect();
                (
                    None,
                    blueprint,
                    HashMap::new(),
                    None,
                    Some(HttpError::method_not_allowed(&refs)),
                )
            }
            MatchOutcome::NotFound => (
                None,
                None,
                HashMap::new(),
                None,
                Some(HttpError::not_found(format!(
                    "No route matches '{}'",
                    http_parts.uri.path()
                ))),
            ),
        };

        let bp_chain = blueprint_chain(blueprint.as_deref());

        let req_parts = RequestParts {
            method: http_parts.method,
            uri: http_parts.uri,
            version: http_parts.version,
            headers: http_parts.headers,
            path_params,
            endpoint,
            blueprint,
            g,
            cookies: cookies.clone(),
            extensions,
            app: Arc::clone(&self.inner),
        };
        let hook_ctx = req_parts.to_hook_context();

        let mut last_error: Option<HttpError> = None;

        let mut response: Response = if let Some(err) = route_error {
            last_error = Some(err.clone());
            self.dispatch_error(&bp_chain, hook_ctx.clone(), err).await
        } else {
            // 1. Run app-level then blueprint-chain before_request hooks.
            let mut short_circuit: Option<Response> = None;
            let mut before_err: Option<HttpError> = None;

            for hook in &self.inner.before_hooks {
                match hook(hook_ctx.clone()).await {
                    Ok(Some(resp)) => {
                        short_circuit = Some(resp);
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        before_err = Some(e);
                        break;
                    }
                }
            }

            if short_circuit.is_none() && before_err.is_none() {
                'bp_before: for bp_name in &bp_chain {
                    if let Some(bp_hooks) = self.inner.blueprint_hooks.get(bp_name) {
                        for hook in &bp_hooks.before {
                            match hook(hook_ctx.clone()).await {
                                Ok(Some(resp)) => {
                                    short_circuit = Some(resp);
                                    break 'bp_before;
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    before_err = Some(e);
                                    break 'bp_before;
                                }
                            }
                        }
                    }
                }
            }

            if let Some(err) = before_err {
                last_error = Some(err.clone());
                self.dispatch_error(&bp_chain, hook_ctx.clone(), err).await
            } else if let Some(resp) = short_circuit {
                resp
            } else if let Some(handler) = matched_handler {
                let request = Request::new(req_parts, body);
                match handler.call(request).await {
                    Ok(resp) => resp,
                    Err(err) => {
                        last_error = Some(err.clone());
                        self.dispatch_error(&bp_chain, hook_ctx.clone(), err).await
                    }
                }
            } else {
                Response::empty(StatusCode::INTERNAL_SERVER_ERROR)
            }
        };

        // 2. Run after_request hooks in reverse order (innermost blueprint -> outer -> app).
        let mut after_error: Option<HttpError> = None;
        'bp_after: for bp_name in bp_chain.iter().rev() {
            if let Some(bp_hooks) = self.inner.blueprint_hooks.get(bp_name) {
                for hook in bp_hooks.after.iter().rev() {
                    match hook(hook_ctx.clone(), response).await {
                        Ok(r) => response = r,
                        Err(e) => {
                            after_error = Some(e);
                            response = Response::empty(StatusCode::INTERNAL_SERVER_ERROR);
                            break 'bp_after;
                        }
                    }
                }
            }
        }

        if after_error.is_none() {
            for hook in self.inner.after_hooks.iter().rev() {
                match hook(hook_ctx.clone(), response).await {
                    Ok(r) => response = r,
                    Err(e) => {
                        after_error = Some(e);
                        response = Response::empty(StatusCode::INTERNAL_SERVER_ERROR);
                        break;
                    }
                }
            }
        }

        if let Some(err) = after_error {
            last_error = Some(err.clone());
            response = self.dispatch_error(&bp_chain, hook_ctx.clone(), err).await;
        }

        // 3. Flush queued Set-Cookie headers from Cookies / Session onto the Response.
        for cookie in cookies.outgoing_cookies() {
            response.add_cookie(&cookie);
        }

        // 4. Strip body for HEAD requests while preserving headers & status.
        if is_head {
            let status = response.status();
            let headers = response.headers().clone();
            let mut empty = Response::empty(status);
            *empty.headers_mut() = headers;
            response = empty;
        }

        // 5. Run teardown_request hooks unconditionally (blueprint inner->outer, then app).
        for bp_name in bp_chain.iter().rev() {
            if let Some(bp_hooks) = self.inner.blueprint_hooks.get(bp_name) {
                for hook in bp_hooks.teardown.iter().rev() {
                    hook(hook_ctx.clone(), last_error.clone()).await;
                }
            }
        }
        for hook in self.inner.teardown_hooks.iter().rev() {
            hook(hook_ctx.clone(), last_error.clone()).await;
        }

        response
    }

    async fn dispatch_error(
        &self,
        bp_chain: &[String],
        ctx: HookContext,
        err: HttpError,
    ) -> Response {
        let code = err.status.as_u16();
        // Check innermost blueprint -> outer blueprints -> app -> default IntoResponse.
        for bp_name in bp_chain.iter().rev() {
            if let Some(bp_hooks) = self.inner.blueprint_hooks.get(bp_name)
                && let Some(handler) = bp_hooks.error_handlers.get(&code)
            {
                return handler(ctx, err).await;
            }
        }
        if let Some(handler) = self.inner.error_handlers.get(&code) {
            return handler(ctx, err).await;
        }
        err.into_response()
    }

    /// Start the Hyper 1.x HTTP/1.1 + HTTP/2 server with graceful shutdown.
    pub async fn serve(self, addr: impl ToSocketAddrs) -> Result<(), HiveError> {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        info!("Hive server listening on http://{local_addr}");

        let shutdown = shutdown_signal();
        tokio::pin!(shutdown);

        loop {
            tokio::select! {
                _ = &mut shutdown => {
                    info!("Shutdown signal received, stopping Hive server");
                    break;
                }
                accept_res = listener.accept() => {
                    let (stream, _peer) = match accept_res {
                        Ok(pair) => pair,
                        Err(err) => {
                            error!("failed accepting TCP connection: {err}");
                            continue;
                        }
                    };
                    let app = self.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let service = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                            let app = app.clone();
                            async move {
                                let (parts, incoming) = req.into_parts();
                                let hive_req = http::Request::from_parts(parts, Body::from_hyper(incoming));
                                let resp = app.handle_http_request(hive_req).await;
                                Ok::<_, std::convert::Infallible>(resp.into_inner())
                            }
                        });

                        let builder = AutoBuilder::new(TokioExecutor::new());
                        if let Err(err) = builder.serve_connection(io, service).await {
                            tracing::debug!("connection closed with error: {err}");
                        }
                    });
                }
            }
        }

        Ok(())
    }
}

/// Given `"parent.child.leaf"`, returns `["parent", "parent.child", "parent.child.leaf"]`.
fn blueprint_chain(bp: Option<&str>) -> Vec<String> {
    let Some(name) = bp else {
        return Vec::new();
    };
    let mut chain = Vec::new();
    let mut acc = String::new();
    for part in name.split('.') {
        if !acc.is_empty() {
            acc.push('.');
        }
        acc.push_str(part);
        chain.push(acc.clone());
    }
    chain
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
