use std::fmt;

use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::json;
use thiserror::Error;

use crate::response::{IntoResponse, Response};

/// Framework-level startup, configuration, routing, or I/O error.
#[derive(Debug, Error)]
pub enum HiveError {
    #[error("route error: {0}")]
    Route(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http error: {0}")]
    Http(String),
}

/// Request-scoped HTTP error (analogous to Flask's `werkzeug.exceptions.HTTPException` / `abort()`).
#[derive(Debug, Clone)]
pub struct HttpError {
    pub status: StatusCode,
    pub message: String,
    pub headers: HeaderMap,
}

impl HttpError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            headers: HeaderMap::new(),
        }
    }

    pub fn from_u16(status: u16, message: impl Into<String>) -> Self {
        let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Self::new(code, message)
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn method_not_allowed(allowed: &[&str]) -> Self {
        let mut err = Self::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
        if let Ok(val) = HeaderValue::from_str(&allowed.join(", ")) {
            err.headers.insert(http::header::ALLOW, val);
        }
        err
    }

    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)
    }
}

/// Any error can be used with `?` in a handler, like an uncaught exception in Flask:
/// it becomes a 500. The details go to the log, not to the client.
///
/// (This is why `HttpError` itself does not implement `std::error::Error`, the same trick
/// `anyhow::Error` uses.)
impl<E> From<E> for HttpError
where
    E: std::error::Error + Send + Sync + 'static,
{
    fn from(err: E) -> Self {
        tracing::error!(error = %err, "unhandled error in request");
        HttpError::internal("Internal Server Error")
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let body = json!({
            "error": self.message,
            "status": self.status.as_u16(),
        });
        let mut resp = crate::response::Json(body).into_response();
        *resp.status_mut() = self.status;
        for (k, v) in self.headers {
            if let Some(name) = k {
                resp.headers_mut().insert(name, v);
            }
        }
        resp
    }
}

/// Flask-style `abort(status, message)` helper.
pub fn abort(status: u16, message: impl Into<String>) -> HttpError {
    HttpError::from_u16(status, message)
}
