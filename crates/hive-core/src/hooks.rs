use std::future::Future;
use std::sync::Arc;

use crate::error::HttpError;
use crate::extract::BoxFuture;
use crate::request::HookContext;
use crate::response::{IntoResponse, Response};

/// `before_request` hook: return `Ok(Some(response))` to short-circuit the route handler,
/// `Ok(None)` to continue, or `Err(HttpError)` to invoke error handlers.
pub type BeforeHook = Arc<
    dyn Fn(HookContext) -> BoxFuture<'static, Result<Option<Response>, HttpError>> + Send + Sync,
>;

/// `after_request` hook: inspect or mutate the outgoing [`Response`] (runs in reverse order).
pub type AfterHook = Arc<
    dyn Fn(HookContext, Response) -> BoxFuture<'static, Result<Response, HttpError>> + Send + Sync,
>;

/// `teardown_request` hook: always runs at the end of every request for cleanup/logging.
pub type TeardownHook =
    Arc<dyn Fn(HookContext, Option<HttpError>) -> BoxFuture<'static, ()> + Send + Sync>;

/// Error page for one HTTP status code (or for all). If it fails itself, the 500 page is used.
pub type ErrorHandlerFn = Arc<
    dyn Fn(HookContext, HttpError) -> BoxFuture<'static, Result<Response, HttpError>> + Send + Sync,
>;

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
        Box::pin(async move { Ok(fut.await.into_response()) })
    })
}

// --- Argument-free hooks for the `#[before_request]` / `#[after_request]` / `#[errorhandler]`
// attributes. They read the request through `hive::request()` / `g()` / `session()`.

/// What a `#[before_request]` function may return: nothing (go on), `Option<Response>`
/// (`Some` answers the request right away), or a `Result` of those.
pub trait IntoBeforeResult {
    fn into_before_result(self) -> Result<Option<Response>, HttpError>;
}

impl IntoBeforeResult for () {
    fn into_before_result(self) -> Result<Option<Response>, HttpError> {
        Ok(None)
    }
}

impl IntoBeforeResult for Option<Response> {
    fn into_before_result(self) -> Result<Option<Response>, HttpError> {
        Ok(self)
    }
}

impl IntoBeforeResult for Result<(), HttpError> {
    fn into_before_result(self) -> Result<Option<Response>, HttpError> {
        self.map(|()| None)
    }
}

impl IntoBeforeResult for Result<Option<Response>, HttpError> {
    fn into_before_result(self) -> Result<Option<Response>, HttpError> {
        self
    }
}

/// What an `#[after_request]` function may return: the `Response` or `Result<Response, HttpError>`.
pub trait IntoAfterResult {
    fn into_after_result(self) -> Result<Response, HttpError>;
}

impl IntoAfterResult for Response {
    fn into_after_result(self) -> Result<Response, HttpError> {
        Ok(self)
    }
}

impl IntoAfterResult for Result<Response, HttpError> {
    fn into_after_result(self) -> Result<Response, HttpError> {
        self
    }
}

pub fn before_hook_from_fn<F, Fut>(f: F) -> BeforeHook
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future + Send + 'static,
    Fut::Output: IntoBeforeResult,
{
    Arc::new(move |_ctx| {
        let fut = f();
        Box::pin(async move { fut.await.into_before_result() })
    })
}

pub fn after_hook_from_fn<F, Fut>(f: F) -> AfterHook
where
    F: Fn(Response) -> Fut + Send + Sync + 'static,
    Fut: Future + Send + 'static,
    Fut::Output: IntoAfterResult,
{
    Arc::new(move |_ctx, resp| {
        let fut = f(resp);
        Box::pin(async move { fut.await.into_after_result() })
    })
}

pub fn error_handler_from_fn<F, Fut>(f: F) -> ErrorHandlerFn
where
    F: Fn(HttpError) -> Fut + Send + Sync + 'static,
    Fut: Future + Send + 'static,
    Fut::Output: crate::handler::IntoHandlerResult,
{
    Arc::new(move |_ctx, err| {
        let status = err.status;
        let fut = f(err);
        Box::pin(async move {
            match crate::handler::IntoHandlerResult::into_handler_result(fut.await) {
                // Unlike Flask, the page keeps the error's status unless it sets its own.
                Ok(resp) if resp.status() == http::StatusCode::OK => Ok(resp.with_status(status)),
                other => other,
            }
        })
    })
}

pub fn teardown_hook_from_fn<F, Fut>(f: F) -> TeardownHook
where
    F: Fn(Option<HttpError>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    Arc::new(move |_ctx, err| Box::pin(f(err)))
}
