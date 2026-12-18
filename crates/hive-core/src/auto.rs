//! Self-registration: routes and hooks written with the attribute macros (`#[get]`,
//! `#[before_request]`, …) are collected at link time and added by [`App::build`](crate::App::build),
//! so they don't have to be listed again with `.route(...)`.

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

inventory::collect!(AutoRoute);
inventory::collect!(AutoHook);

pub(crate) fn routes() -> impl Iterator<Item = &'static AutoRoute> {
    inventory::iter::<AutoRoute>.into_iter()
}

pub(crate) fn hooks() -> impl Iterator<Item = &'static AutoHook> {
    inventory::iter::<AutoHook>.into_iter()
}
