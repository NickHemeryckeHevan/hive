//! Self-registration: routes and hooks written with the attribute macros (`#[get]`,
//! `#[before_request]`, …) are collected at link time and added by [`App::build`](crate::App::build),
//! so they don't have to be listed again with `.route(...)`.

use crate::error::HttpError;
use crate::extract::BoxFuture;
use crate::handler::RouteSpec;
use crate::hooks::{AfterHook, BeforeHook, ErrorHandlerFn, TeardownHook};

/// A route found by the macros. `blueprint` is the full blueprint name (`"api"`, `"admin.users"`).
pub struct AutoRoute {
    pub blueprint: Option<&'static str>,
    /// `TypeId` of the handler function, so `.route(handler)` can find this route.
    pub id: fn() -> std::any::TypeId,
    pub make: fn() -> RouteSpec,
}

pub enum AutoHookKind {
    Before(fn() -> BeforeHook),
    After(fn() -> AfterHook),
    Teardown(fn() -> TeardownHook),
    /// Status code, or 0 for every error.
    Error(u16, fn() -> ErrorHandlerFn),
}

/// A hook found by the macros, app-wide or for one blueprint.
pub struct AutoHook {
    pub blueprint: Option<&'static str>,
    pub kind: AutoHookKind,
}

/// A function marked `#[job]`, `#[every]` or `#[daily]`; run by the feature `jobs`.
pub struct AutoJob {
    pub name: &'static str,
    pub when: JobTime,
    pub tries: u32,
    /// Runs it with its arguments as JSON.
    pub run: fn(serde_json::Value) -> BoxFuture<'static, Result<(), HttpError>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobTime {
    /// When something puts it in the queue.
    Queued,
    /// Every so many seconds.
    Every(u64),
    /// Every day, so many seconds after midnight UTC.
    Daily(u64),
}

/// State that tells [`App::build`](crate::App::build) that jobs are taken care of.
pub struct JobsEnabled;

inventory::collect!(AutoJob);
inventory::collect!(AutoRoute);
inventory::collect!(AutoHook);

pub(crate) fn routes() -> impl Iterator<Item = &'static AutoRoute> {
    inventory::iter::<AutoRoute>.into_iter()
}

pub(crate) fn hooks() -> impl Iterator<Item = &'static AutoHook> {
    inventory::iter::<AutoHook>.into_iter()
}

pub fn jobs() -> impl Iterator<Item = &'static AutoJob> {
    inventory::iter::<AutoJob>.into_iter()
}

/// Read the arguments of a job. Someone who changed them while old jobs still wait gets a clear
/// error in the log.
#[doc(hidden)]
pub fn job_args<T: serde::de::DeserializeOwned>(args: serde_json::Value) -> Result<T, HttpError> {
    serde_json::from_value(args)
        .map_err(|e| HttpError::internal(format!("the arguments no longer fit the job: {e}")))
}
