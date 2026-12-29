use std::collections::HashMap;
use std::future::Future;

use http::Method;

use crate::error::HttpError;
use crate::handler::{Handler, RouteSpec, into_erased, macro_routes_of};
use crate::hooks::{
    AfterHook, BeforeHook, ErrorHandlerFn, TeardownHook, make_after_hook, make_before_hook,
    make_error_handler, make_teardown_hook,
};
use crate::request::HookContext;
use crate::response::{IntoResponse, Response};

/// Composable group of routes, hooks, and error handlers (analogous to Flask's `Blueprint`).
pub struct Blueprint {
    pub(crate) name: String,
    pub(crate) url_prefix: String,
    pub(crate) routes: Vec<RouteSpec>,
    pub(crate) children: Vec<Blueprint>,
    pub(crate) before_hooks: Vec<BeforeHook>,
    pub(crate) after_hooks: Vec<AfterHook>,
    pub(crate) teardown_hooks: Vec<TeardownHook>,
    pub(crate) error_handlers: HashMap<u16, ErrorHandlerFn>,
    pub(crate) errors: Vec<String>,
}

impl Blueprint {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            url_prefix: String::new(),
            routes: Vec::new(),
            children: Vec::new(),
            before_hooks: Vec::new(),
            after_hooks: Vec::new(),
            teardown_hooks: Vec::new(),
            error_handlers: HashMap::new(),
            errors: Vec::new(),
        }
    }

    pub fn url_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.url_prefix = prefix.into();
        self
    }

    /// Add a handler written with a route attribute (`#[get("/users")]`). Only needed with
    /// `App::manual_routes()`; otherwise use `blueprint = name` in the attribute.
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

    /// Imperatively register a route with explicit methods and endpoint name.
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

    /// Nest a child [`Blueprint`] under this blueprint's URL prefix and scope.
    pub fn register_blueprint(mut self, child: Blueprint) -> Self {
        self.children.push(child);
        self
    }

    /// Register a blueprint-scoped `before_request` hook.
    pub fn before_request<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Response>, HttpError>> + Send + 'static,
    {
        self.before_hooks.push(make_before_hook(f));
        self
    }

    /// Register a blueprint-scoped `after_request` hook.
    pub fn after_request<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext, Response) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Response, HttpError>> + Send + 'static,
    {
        self.after_hooks.push(make_after_hook(f));
        self
    }

    /// Register a blueprint-scoped `teardown_request` hook.
    pub fn teardown_request<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(HookContext, Option<HttpError>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.teardown_hooks.push(make_teardown_hook(f));
        self
    }

    /// Register a blueprint-scoped error handler for an HTTP status code.
    pub fn error_handler<F, Fut, Res>(mut self, status: u16, f: F) -> Self
    where
        F: Fn(HookContext, HttpError) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Res> + Send + 'static,
        Res: IntoResponse,
    {
        self.error_handlers.insert(status, make_error_handler(f));
        self
    }
}

pub(crate) fn default_endpoint_name(method: &str, rule: &str) -> String {
    let cleaned: String = rule
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{method}_{}", cleaned.trim_matches('_'))
}
