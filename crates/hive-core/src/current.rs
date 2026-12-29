//! Flask-style request globals: `request()`, `g()`, `url_for(...)`.
//!
//! Every request runs inside a tokio task-local scope holding its [`HookContext`], so handlers
//! and hooks can reach the current request without taking it as an argument. Each request gets
//! its own value, and it survives `.await`. It is *not* carried into tasks you `tokio::spawn`
//! yourself: clone what you need (`request()`, `g()`) before spawning.

use crate::context::G;
use crate::error::HttpError;
use crate::request::HookContext;

tokio::task_local! {
    static CURRENT: HookContext;
}

/// Run `fut` with `ctx` as the current request (used by the app for every request).
pub async fn scope<F: std::future::Future>(ctx: HookContext, fut: F) -> F::Output {
    CURRENT.scope(ctx, fut).await
}

/// The current request, or `None` outside a request (e.g. at startup or in a spawned task).
pub fn try_request() -> Option<HookContext> {
    CURRENT.try_with(Clone::clone).ok()
}

/// The current request (like Flask's `request`): method, uri, headers, path params, cookies, …
///
/// # Panics
/// Outside a request, like Flask's "working outside of request context" error.
/// Use [`try_request`] where that can happen.
pub fn request() -> HookContext {
    try_request().expect(
        "hive::request() called outside a request (in a spawned task, clone what you need first)",
    )
}

/// The current request's `g` scratchpad (like Flask's `g`).
///
/// # Panics
/// Outside a request; see [`request`].
pub fn g() -> G {
    request().g.clone()
}

/// Shared state added with `App::state(...)`, for use inside a handler, hook, job or other
/// background work.
///
/// # Panics
/// Outside those, or when the app has no state of type `T` (like a missing Flask extension).
pub fn state<T: Send + Sync + 'static>() -> std::sync::Arc<T> {
    let app = crate::background::try_app()
        .expect("hive::state() called outside a request or background work");
    app.state::<T>().unwrap_or_else(|| {
        panic!(
            "no `{0}` in the app: add `.state(...)` with a `{0}` to App",
            std::any::type_name::<T>()
        )
    })
}

/// Build a URL for an endpoint of the running app (like Flask's `url_for`).
/// The [`url_for!`](crate::url_for!) macro is the short form.
pub fn url_for(endpoint: &str, params: &[(&str, &str)]) -> Result<String, HttpError> {
    let ctx =
        try_request().ok_or_else(|| HttpError::internal("url_for() called outside a request"))?;
    ctx.url_for(endpoint, params)
}

/// `url_for!("index")`, `url_for!("api.get_user", id = 42)`.
///
/// Like Flask, an unknown endpoint or missing value is an error: the macro ends with `?`,
/// so it turns into a 500 (or your 500 handler) when used in a handler returning [`Reply`](crate::Reply).
/// Call [`url_for()`](crate::url_for()) instead to handle the error yourself.
#[macro_export]
macro_rules! url_for {
    ($endpoint:expr $(, $key:ident = $val:expr)* $(,)?) => {
        $crate::url_for(
            $endpoint,
            &[$((::core::stringify!($key), ::std::string::ToString::to_string(&$val).as_str())),*],
        )?
    };
}

/// Stop the request with an HTTP error, like Flask's `abort()`. Returns from the handler.
///
/// `abort!(404)`, `abort!(400, "Username is required")`, `abort!(404, "User {id} not found")`.
#[macro_export]
macro_rules! abort {
    ($status:expr) => {
        return ::core::result::Result::Err(::core::convert::Into::into($crate::abort(
            $status,
            $crate::StatusCode::from_u16($status)
                .ok()
                .and_then(|s| s.canonical_reason())
                .unwrap_or("Error"),
        )))
    };
    ($status:expr, $($msg:tt)+) => {
        return ::core::result::Result::Err(::core::convert::Into::into($crate::abort(
            $status,
            ::std::format!($($msg)+),
        )))
    };
}
