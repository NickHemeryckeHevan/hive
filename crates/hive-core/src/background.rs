//! Work outside a request: started by one, by the app itself, or on a schedule.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use futures_util::FutureExt;

use crate::app::{AppInner, CompiledApp};
use crate::error::HttpError;

tokio::task_local! {
    static APP: CompiledApp;
}

/// How background work may end: with nothing, or with a `Result` whose error is logged.
pub trait Outcome {
    fn outcome(self) -> Result<(), HttpError>;
}

impl Outcome for () {
    fn outcome(self) -> Result<(), HttpError> {
        Ok(())
    }
}

impl<E: Into<HttpError>> Outcome for Result<(), E> {
    fn outcome(self) -> Result<(), HttpError> {
        self.map_err(Into::into)
    }
}

/// The type of a loop that never ends, which can only be named this way for now.
type Never = <fn() -> ! as Returns>::Output;

#[doc(hidden)]
pub trait Returns {
    type Output;
}

impl<T> Returns for fn() -> T {
    type Output = T;
}

impl Outcome for Never {
    fn outcome(self) -> Result<(), HttpError> {
        self
    }
}

/// The app this code runs in: of the current request, or of background work.
pub fn try_app() -> Option<CompiledApp> {
    let of_request =
        crate::current::try_request().map(|r| CompiledApp::from_inner(Arc::clone(&r.app)));
    of_request.or_else(|| APP.try_with(Clone::clone).ok())
}

/// Do something after answering: `background(async move { mail.send().await })`.
///
/// Unlike with `tokio::spawn`, errors and panics are logged, `state::<T>()` works in it, and when
/// the server stops it gets `SHUTDOWN_TIMEOUT` seconds to finish. If the server crashes the work
/// is lost: use a `#[job]` (feature `jobs`) for what must happen.
///
/// # Panics
/// Outside a request, a job or a start hook.
pub fn background<F>(work: F)
where
    F: Future + Send + 'static,
    F::Output: Outcome + Send,
{
    let app = try_app().expect("hive::background() called outside a request or background work");
    app.background(work);
}

impl CompiledApp {
    /// Run `work` with this app as the current one, so `state::<T>()` works in it.
    pub async fn scope<F: Future>(&self, work: F) -> F::Output {
        APP.scope(self.clone(), work).await
    }

    /// Like [`background`], from code that has the app at hand.
    pub fn background<F>(&self, work: F)
    where
        F: Future + Send + 'static,
        F::Output: Outcome + Send,
    {
        let app = self.clone();
        self.inner().tasks.spawn(async move {
            if let Err(err) = app.attempt(work).await {
                tracing::error!("background work failed: {err}");
            }
        });
    }

    /// Run `work` in this app; a panic becomes an error.
    pub async fn attempt<F>(&self, work: F) -> Result<(), HttpError>
    where
        F: Future,
        F::Output: Outcome,
    {
        match AssertUnwindSafe(self.scope(work)).catch_unwind().await {
            Ok(done) => done.outcome(),
            Err(panic) => Err(panicked(panic)),
        }
    }

    /// Completes when the server is asked to stop. Loops in the background should end then.
    pub async fn stopping(&self) {
        self.inner().stopping.cancelled().await;
    }

    pub fn is_stopping(&self) -> bool {
        self.inner().stopping.is_cancelled()
    }
}

impl AppInner {
    pub(crate) fn stop(&self) {
        self.stopping.cancel();
        self.tasks.close();
    }
}

pub(crate) fn panicked(panic: Box<dyn std::any::Any + Send>) -> HttpError {
    let msg = panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown reason".to_string());
    HttpError::internal(format!("panicked: {msg}"))
}
