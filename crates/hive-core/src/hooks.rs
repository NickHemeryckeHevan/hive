use std::future::Future;
use std::sync::Arc;

use crate::error::HttpError;
use crate::extract::BoxFuture;
use crate::request::HookContext;
use crate::response::{IntoResponse, Response};

/// `before_request` hook: return `Ok(Some(response))` to short-circuit the route handler,
/// `Ok(None)` to continue, or `Err(HttpError)` to invoke error handlers.
pub type BeforeHook =
    Arc<dyn Fn(HookContext) -> BoxFuture<'static, Result<Option<Response>, HttpError>> + Send + Sync>;

/// `after_request` hook: inspect or mutate the outgoing [`Response`] (runs in reverse order).
pub type AfterHook =
    Arc<dyn Fn(HookContext, Response) -> BoxFuture<'static, Result<Response, HttpError>> + Send + Sync>;

/// `teardown_request` hook: always runs at the end of every request for cleanup/logging.
pub type TeardownHook =
    Arc<dyn Fn(HookContext, Option<HttpError>) -> BoxFuture<'static, ()> + Send + Sync>;

/// Error handler registered for a specific HTTP status code.
pub type ErrorHandlerFn =
    Arc<dyn Fn(HookContext, HttpError) -> BoxFuture<'static, Response> + Send + Sync>;

pub fn make_before_hook<F, Fut>(f: F) -> BeforeHook
where
    F: Fn(HookContext) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Option<Response>, HttpError>> + Send + 'static,
{
    Arc::new(move |ctx| Box::pin(f(ctx)))
}

pub fn make_after_hook<F, Fut>(f: F) -> AfterHook
where
    F: Fn(HookContext, Response) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Response, HttpError>> + Send + 'static,
{
    Arc::new(move |ctx, resp| Box::pin(f(ctx, resp)))
}

pub fn make_teardown_hook<F, Fut>(f: F) -> TeardownHook
where
    F: Fn(HookContext, Option<HttpError>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    Arc::new(move |ctx, err| Box::pin(f(ctx, err)))
}

pub fn make_error_handler<F, Fut, Res>(f: F) -> ErrorHandlerFn
where
    F: Fn(HookContext, HttpError) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
{
    Arc::new(move |ctx, err| {
        let fut = f(ctx, err);
        Box::pin(async move { fut.await.into_response() })
    })
}
