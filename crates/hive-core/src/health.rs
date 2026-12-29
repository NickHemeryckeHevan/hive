//! Health checks for load balancers, and one log line per request.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, json};

use crate::app::{App, Component};
use crate::background::try_app;
use crate::error::HttpError;
use crate::extract::BoxFuture;
use crate::response::{IntoResponse, Response};

pub(crate) const LIVE: &str = "health";
pub(crate) const READY: &str = "health_ready";

pub(crate) type HealthCheck =
    Arc<dyn Fn() -> BoxFuture<'static, Result<(), HttpError>> + Send + Sync>;

/// Two addresses for load balancers and container platforms:
///
/// - `/health` answers 200 as long as the app runs. If it doesn't, restart it.
/// - `/health/ready` answers 200 when the app can do its work: every check added with
///   [`App::health_check`] passes (the database adds its own) and it isn't stopping. Otherwise
///   503: send visitors elsewhere, but don't restart.
#[derive(Debug, Clone)]
pub struct Health {
    path: String,
}

impl Default for Health {
    fn default() -> Self {
        Self::new()
    }
}

impl Health {
    pub fn new() -> Self {
        Self::at("/health")
    }

    pub fn at(path: impl Into<String>) -> Self {
        Self { path: path.into() }
    }
}

impl Component for Health {
    fn register(self, app: App) -> App {
        let path = self.path.trim_end_matches('/').to_string();
        app.add_route(path.clone(), vec![http::Method::GET], LIVE, || async {
            fresh(json!({ "status": "ok" }).into_response())
        })
        .add_route(
            format!("{path}/ready"),
            vec![http::Method::GET],
            READY,
            ready,
        )
    }
}

async fn ready() -> Response {
    let Some(app) = try_app() else {
        return HttpError::internal("health check outside a request").into_response();
    };
    let mut healthy = !app.is_stopping();
    let mut checks = Map::new();
    let results = app
        .inner()
        .health_checks
        .iter()
        .map(|(name, check)| async move {
            let done = tokio::time::timeout(Duration::from_secs(5), check()).await;
            let result =
                done.unwrap_or_else(|_| Err(HttpError::internal("took longer than 5 seconds")));
            (name, result)
        });
    for (name, result) in futures_util::future::join_all(results).await {
        // What exactly is wrong goes to the log: everyone can open this page.
        if let Err(err) = &result {
            tracing::warn!("health check '{name}' failed: {err}");
            healthy = false;
        }
        checks.insert(
            name.clone(),
            json!(if result.is_ok() { "ok" } else { "failed" }),
        );
    }
    let status = match (healthy, app.is_stopping()) {
        (true, _) => "ok",
        (_, true) => "stopping",
        _ => "failed",
    };
    let code = if healthy { 200 } else { 503 };
    fresh((json!({ "status": status, "checks": checks }), code).into_response())
}

fn fresh(resp: Response) -> Response {
    resp.header("cache-control", "no-store")
}

/// Logs every request in one line and gives it an id. The id is in all log lines written while
/// handling it, in the `x-request-id` header of the answer and in the text of a server error, so a
/// visitor who reports a problem can be found in the log.
///
/// Set the environment variable `HIVE_LOG_FORMAT=json` for logs a machine can read. Behind a
/// proxy (`TRUSTED_PROXIES`) an `x-request-id` it sends is used.
#[derive(Debug, Clone, Copy, Default)]
pub struct RequestLog;

impl Component for RequestLog {
    fn register(self, app: App) -> App {
        app.state(self)
    }
}

/// An id sent by a proxy, if it is safe to put in a log.
pub(crate) fn sent_id(raw: Option<&http::HeaderValue>) -> Option<String> {
    let id = raw?.to_str().ok()?;
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_.:=;".contains(c);
    ((1..=128).contains(&id.len()) && id.chars().all(fine)).then(|| id.to_string())
}
