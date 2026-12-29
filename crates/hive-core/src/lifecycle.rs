//! What happens to one request: hooks, handler, error pages, cookies, teardown.

use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Instant;

use futures_util::FutureExt;
use http::{HeaderValue, Method, StatusCode, header};
use http_body::Body as _;
use tracing::{Instrument, debug, error, info};

use crate::app::{AppInner, BlueprintHooks, CompiledApp};
use crate::background::panicked;
use crate::context::{Cookies, G, TypeMap};
use crate::error::HttpError;
use crate::extract::BoxFuture;
use crate::handler::ErasedHandler;
use crate::hooks::ErrorHandlerFn;
use crate::request::{HookContext, PeerAddr, Request, RequestId, RequestParts, client_ip};
use crate::response::{Body, IntoResponse, Response};
use crate::router::MatchOutcome;

/// What the router decided, carried out after the `before_request` hooks.
enum Action {
    Call(Arc<dyn ErasedHandler>),
    Answer(Response),
    Fail(HttpError),
}

impl CompiledApp {
    /// Execute the full Flask-inspired request lifecycle on an [`http::Request<Body>`].
    ///
    /// 1. `before_request` hooks, app first, then blueprints from outer to inner. As in Flask
    ///    the app's hooks also run for unknown URLs, so an error page can use the session.
    /// 2. The handler, or an error page.
    /// 3. `after_request` hooks in reverse order, then cookies are added.
    /// 4. `teardown_request` hooks, always: also after a panic or when the visitor left.
    pub async fn handle_http_request(&self, req: http::Request<Body>) -> Response {
        let started = Instant::now();
        let app = self.inner();
        let (mut head, body) = req.into_parts();

        let mut endpoint = None;
        let mut blueprint = None;
        let mut path_params = HashMap::new();
        let action = match app.router.match_request(&head.method, head.uri.path()) {
            MatchOutcome::Matched {
                endpoint: name,
                blueprint: bp,
                handler,
                params,
            } => {
                endpoint = Some(name);
                blueprint = bp;
                path_params = params;
                Action::Call(handler)
            }
            MatchOutcome::MethodNotAllowed {
                allowed,
                blueprint: bp,
            } => {
                blueprint = bp;
                if head.method == Method::OPTIONS {
                    let allow = allowed.join(", ");
                    Action::Answer(Response::empty(StatusCode::OK).header(header::ALLOW, allow))
                } else {
                    let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
                    Action::Fail(HttpError::method_not_allowed(&allowed))
                }
            }
            MatchOutcome::AddSlash => Action::Answer(add_slash(&head.uri)),
            MatchOutcome::NotFound => Action::Fail(HttpError::not_found("Not Found")),
        };
        let chain = blueprint_chain(blueprint.as_deref());

        let peer = head.extensions.get::<PeerAddr>().map(|p| p.0);
        let extensions = TypeMap::new();
        if let Some(upgrade) = head.extensions.remove::<hyper::upgrade::OnUpgrade>()
            && head.headers.contains_key(header::UPGRADE)
        {
            extensions.insert(upgrade); // for WebSockets
        }
        let mut span = tracing::Span::none();
        let mut request_id = None;
        if app.log_requests {
            let sent = (app.config.trusted_proxies() > 0)
                .then(|| crate::health::sent_id(head.headers.get("x-request-id")))
                .flatten();
            let id = sent.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            span = tracing::info_span!("request", %id);
            request_id = HeaderValue::from_str(&id).ok();
            extensions.insert(RequestId(id));
        }
        let cookies = Cookies::from_headers(&head.headers);
        let parts = RequestParts {
            remote_addr: client_ip(peer, &head.headers, app.config.trusted_proxies()),
            method: head.method,
            uri: head.uri,
            version: head.version,
            headers: head.headers,
            path_params,
            endpoint,
            blueprint,
            g: G::new(),
            cookies: cookies.clone(),
            extensions,
            app: Arc::clone(app),
        };
        let ctx = parts.to_hook_context();

        // Everything below runs with this request as `hive::request()`.
        let work = crate::current::scope(ctx.clone(), async move {
            let mut teardown = Teardown::new(app, &ctx, &chain);

            let outcome = match run_before_hooks(app, &chain, &ctx).await {
                Ok(Some(early)) => Ok(early),
                Err(err) => Err(err),
                Ok(None) => match action {
                    Action::Answer(resp) => Ok(resp),
                    Action::Fail(err) => Err(err),
                    Action::Call(handler) => {
                        caught(|| handler.call(Request::new(parts, body))).await
                    }
                },
            };
            let mut response = match outcome {
                Ok(resp) => resp,
                Err(err) => {
                    teardown.error = Some(err.clone());
                    error_page(app, &chain, &ctx, err).await
                }
            };

            response = match run_after_hooks(app, &chain, &ctx, response).await {
                Ok(resp) => resp,
                Err(err) => {
                    teardown.error = Some(err.clone());
                    error_page(app, &chain, &ctx, err).await
                }
            };

            for cookie in cookies.outgoing_cookies() {
                response.add_cookie(&cookie);
            }
            for hook in &app.last_hooks {
                let kept = response.status();
                response = match caught(|| hook(ctx.clone(), response)).await {
                    Ok(resp) => resp,
                    Err(err) => {
                        error!("{} {} ({kept}): {err}", ctx.method, ctx.path());
                        err.into_response()
                    }
                };
            }
            if let Some(id) = request_id {
                response.headers_mut().insert("x-request-id", id);
            }
            if ctx.method == Method::HEAD {
                response = without_body(response);
            }

            teardown.finish().await;

            let (status, took) = (response.status().as_u16(), started.elapsed());
            let quiet = is_health_check(&ctx) && status < 400;
            if (app.config.debug() || app.log_requests) && !quiet {
                info!("{} {} {status} {took:.1?}", ctx.method, ctx.path());
            } else {
                debug!("{} {} {status} {took:.1?}", ctx.method, ctx.path());
            }
            response
        });
        work.instrument(span).await
    }
}

/// A load balancer asks every few seconds; that would drown everything else in the log.
fn is_health_check(ctx: &HookContext) -> bool {
    let name = ctx.endpoint.as_deref();
    name == Some(crate::health::LIVE) || name == Some(crate::health::READY)
}

/// The hooks of each blueprint around this request, outer to inner.
fn blueprint_hooks<'a>(
    app: &'a AppInner,
    chain: &'a [String],
) -> impl DoubleEndedIterator<Item = &'a BlueprintHooks> {
    chain.iter().filter_map(|bp| app.blueprint_hooks.get(bp))
}

async fn run_before_hooks(
    app: &AppInner,
    chain: &[String],
    ctx: &HookContext,
) -> Result<Option<Response>, HttpError> {
    let of_blueprints = blueprint_hooks(app, chain).flat_map(|bp| &bp.before);
    for hook in app
        .first_hooks
        .iter()
        .chain(&app.before_hooks)
        .chain(of_blueprints)
    {
        if let Some(resp) = caught(|| hook(ctx.clone())).await? {
            return Ok(Some(resp));
        }
    }
    Ok(None)
}

async fn run_after_hooks(
    app: &AppInner,
    chain: &[String],
    ctx: &HookContext,
    mut response: Response,
) -> Result<Response, HttpError> {
    let of_blueprints = blueprint_hooks(app, chain)
        .rev()
        .flat_map(|bp| bp.after.iter().rev());
    for hook in of_blueprints.chain(app.after_hooks.iter().rev()) {
        response = caught(|| hook(ctx.clone(), response)).await?;
    }
    Ok(response)
}

/// Log server errors and answer with the closest error page. If that page fails too, the
/// visitor gets the 500 page, and if even that one fails the built-in answer.
async fn error_page(
    app: &AppInner,
    chain: &[String],
    ctx: &HookContext,
    mut err: HttpError,
) -> Response {
    for _ in 0..2 {
        if err.status.is_server_error() {
            let detail = err.detail().unwrap_or(&err.message);
            error!("{} {}: {detail}", ctx.method, ctx.path());
        }
        let Some(page) = find_error_handler(app, chain, err.status.as_u16()) else {
            return err.into_response();
        };
        let was = err.status;
        match caught(|| page(ctx.clone(), err)).await {
            Ok(resp) => return resp,
            Err(next) => err = next,
        }
        if was == StatusCode::INTERNAL_SERVER_ERROR {
            break;
        }
    }
    error!(
        "{} {}: the error page failed: {err}",
        ctx.method,
        ctx.path()
    );
    err.into_response()
}

/// As in Flask: first a handler for exactly this status, inner blueprint to app, then one for
/// all errors (registered as status 0).
fn find_error_handler<'a>(
    app: &'a AppInner,
    chain: &'a [String],
    status: u16,
) -> Option<&'a ErrorHandlerFn> {
    [status, 0].iter().find_map(|code| {
        blueprint_hooks(app, chain)
            .rev()
            .map(|bp| &bp.error_handlers)
            .chain([&app.error_handlers])
            .find_map(|handlers| handlers.get(code))
    })
}

/// Run user code; a panic becomes a 500 instead of breaking the connection.
async fn caught<T>(
    start: impl FnOnce() -> BoxFuture<'static, Result<T, HttpError>>,
) -> Result<T, HttpError> {
    let run = AssertUnwindSafe(async move { start().await });
    run.catch_unwind()
        .await
        .unwrap_or_else(|panic| Err(panicked(panic)))
}

/// Runs the `teardown_request` hooks. When the visitor disconnects the request is dropped
/// halfway; the hooks then run in a task of their own, with a 499 error.
struct Teardown {
    app: Arc<AppInner>,
    ctx: HookContext,
    chain: Vec<String>,
    error: Option<HttpError>,
    pending: bool,
}

impl Teardown {
    fn new(app: &Arc<AppInner>, ctx: &HookContext, chain: &[String]) -> Self {
        let pending = !app.teardown_hooks.is_empty()
            || blueprint_hooks(app, chain).any(|bp| !bp.teardown.is_empty());
        Self {
            app: Arc::clone(app),
            ctx: ctx.clone(),
            chain: chain.to_vec(),
            error: None,
            pending,
        }
    }

    async fn finish(mut self) {
        if self.pending {
            self.run().await;
            self.pending = false;
        }
    }

    fn run(&self) -> impl Future<Output = ()> + Send + 'static {
        let hooks: Vec<_> = blueprint_hooks(&self.app, &self.chain)
            .rev()
            .flat_map(|bp| bp.teardown.iter().rev())
            .chain(self.app.teardown_hooks.iter().rev())
            .cloned()
            .collect();
        let (ctx, error) = (self.ctx.clone(), self.error.clone());
        async move {
            for hook in hooks {
                let (ctx, error) = (ctx.clone(), error.clone());
                let done = caught(move || {
                    Box::pin(async move {
                        hook(ctx, error).await;
                        Ok(())
                    })
                });
                if let Err(err) = done.await {
                    error!("a teardown_request hook failed: {err}");
                }
            }
        }
    }
}

impl Drop for Teardown {
    fn drop(&mut self) {
        if self.pending
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            self.error = Some(HttpError::from_u16(499, "the client disconnected"));
            runtime.spawn(crate::current::scope(self.ctx.clone(), self.run()));
        }
    }
}

/// `/about` → `/about/`, keeping the query. 308 repeats the request with the same method.
fn add_slash(uri: &http::Uri) -> Response {
    // One leading slash only: `//evil.com/` would lead to another site.
    let mut to = format!("/{}/", uri.path().trim_start_matches(['/', '\\']));
    if let Some(query) = uri.query() {
        to.push('?');
        to.push_str(query);
    }
    Response::empty(StatusCode::PERMANENT_REDIRECT).header(header::LOCATION, to)
}

/// A HEAD answer: the headers of the GET answer, including its length, without the body.
fn without_body(response: Response) -> Response {
    let (mut head, body) = response.into_inner().into_parts();
    if let Some(len) = body.size_hint().exact()
        && !head.headers.contains_key(header::CONTENT_LENGTH)
    {
        head.headers
            .insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }
    Response::from_inner(http::Response::from_parts(head, Body::empty()))
}

/// Given `"parent.child.leaf"`, returns `["parent", "parent.child", "parent.child.leaf"]`.
fn blueprint_chain(bp: Option<&str>) -> Vec<String> {
    let Some(name) = bp else {
        return Vec::new();
    };
    name.match_indices('.')
        .map(|(dot, _)| name[..dot].to_string())
        .chain([name.to_string()])
        .collect()
}
