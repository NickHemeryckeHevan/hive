use std::fmt;

use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::json;
use thiserror::Error;

use crate::response::{Html, IntoResponse, Response};

/// Framework-level startup, configuration, routing, or I/O error.
#[derive(Error)]
pub enum HiveError {
    #[error("route error: {0}")]
    Route(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not start: {0}")]
    Start(String),
    #[error("http error: {0}")]
    Http(String),
}

/// Readable when `main` returns it (`Error: route error: …`).
impl fmt::Debug for HiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Request-scoped HTTP error (analogous to Flask's `werkzeug.exceptions.HTTPException` / `abort()`).
///
/// `message` is for the visitor. What went wrong inside the app goes in [`HttpError::detail`]:
/// that is logged, and only shown to the visitor when the config value `DEBUG` is on.
#[derive(Debug, Clone)]
pub struct HttpError {
    pub status: StatusCode,
    pub message: String,
    pub headers: HeaderMap,
    // Boxed: every handler returns this type, also when nothing goes wrong.
    more: Box<More>,
}

#[derive(Debug, Clone, Default)]
struct More {
    detail: Option<String>,
    fields: Vec<(String, String)>,
}

impl HttpError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            headers: HeaderMap::new(),
            more: Box::default(),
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

    pub fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, message)
    }

    /// A 500. `detail` says what went wrong: it is logged, the visitor only sees
    /// "Internal Server Error" (use `abort(500, "...")` for a message visitors may read).
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").with_detail(detail)
    }

    /// A 422 about one field of what was sent: `invalid("email", "is already in use")`.
    pub fn invalid(field: impl Into<String>, problem: impl Into<String>) -> Self {
        Self::invalid_fields(vec![(field.into(), problem.into())])
    }

    pub(crate) fn invalid_fields(fields: Vec<(String, String)>) -> Self {
        let all: Vec<String> = fields
            .iter()
            .map(|(field, problem)| format!("{field} {problem}").trim().to_string())
            .collect();
        let mut err = Self::new(StatusCode::UNPROCESSABLE_ENTITY, all.join("; "));
        err.more.fields = fields;
        err
    }

    pub(crate) fn with_fields(mut self, fields: Vec<(String, String)>) -> Self {
        self.more.fields = fields;
        self
    }

    /// The fields this error is about, with what is wrong with each. In a JSON answer they are in
    /// `fields`, so a form can show them in the right place.
    pub fn fields(&self) -> &[(String, String)] {
        &self.more.fields
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Attach information for the log.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.more.detail = Some(detail.into());
        self
    }

    /// What went wrong inside the app; not meant for visitors.
    pub fn detail(&self) -> Option<&str> {
        self.more.detail.as_deref()
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.status.as_u16(), self.message)?;
        match &self.more.detail {
            Some(detail) => write!(f, " ({detail})"),
            None => Ok(()),
        }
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
        let mut detail = err.to_string();
        let mut source = err.source();
        while let Some(cause) = source {
            detail.push_str(&format!(": {cause}"));
            source = cause.source();
        }
        HttpError::internal(detail)
    }
}

/// The built-in error answer: a small page for browsers, JSON for everything else.
impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let req = crate::current::try_request();
        let detail = self
            .more
            .detail
            .as_deref()
            .filter(|_| req.as_ref().is_some_and(|r| r.config().debug()));
        let code = self.status.as_u16();
        // With this, someone who reports a problem can be found in the log.
        let id = (code >= 500)
            .then(|| req.as_ref().and_then(|r| r.id()))
            .flatten();

        let mut resp = if req.as_ref().is_some_and(|r| r.wants_html()) {
            let title = format!("{code} {}", self.status.canonical_reason().unwrap_or(""));
            let mut body = format!(
                "<!doctype html>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<h1>{title}</h1>\n"
            );
            if Some(self.message.as_str()) != self.status.canonical_reason() {
                body.push_str(&format!("<p>{}</p>\n", escape_html(&self.message)));
            }
            if let Some(id) = id {
                body.push_str(&format!(
                    "<p><small>Request {}</small></p>\n",
                    escape_html(&id)
                ));
            }
            if let Some(d) = detail {
                body.push_str(&format!("<pre>{}</pre>\n", escape_html(d)));
            }
            Html(body).into_response()
        } else {
            let mut body = json!({ "error": self.message, "status": code });
            if !self.more.fields.is_empty() {
                let mut fields = serde_json::Map::new();
                for (name, problem) in self.more.fields {
                    // The first problem of a field is enough.
                    fields.entry(name).or_insert_with(|| problem.into());
                }
                body["fields"] = fields.into();
            }
            if let Some(id) = id {
                body["request_id"] = id.into();
            }
            if let Some(d) = detail {
                body["detail"] = d.into();
            }
            body.into_response()
        };

        *resp.status_mut() = self.status;
        for (k, v) in self.headers {
            if let Some(name) = k {
                resp.headers_mut().insert(name, v);
            }
        }
        resp
    }
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Flask-style `abort(status, message)` helper.
pub fn abort(status: u16, message: impl Into<String>) -> HttpError {
    HttpError::from_u16(status, message)
}

/// A 422 about one field, shown next to that field by a frontend:
/// `return Err(invalid("email", "is already in use"));`
pub fn invalid(field: impl Into<String>, problem: impl Into<String>) -> HttpError {
    HttpError::invalid(field, problem)
}

/// Turn a missing value into an HTTP error: `let task = tasks.get(id).or_404()?;`
pub trait OrAbort<T> {
    /// `None` becomes this error: `.or_abort(400, "Pick a file")?`.
    fn or_abort(self, status: u16, message: impl Into<String>) -> Result<T, HttpError>;

    /// `None` becomes a 404, like `get_or_404` in Flask-SQLAlchemy.
    fn or_404(self) -> Result<T, HttpError>;
}

impl<T> OrAbort<T> for Option<T> {
    fn or_abort(self, status: u16, message: impl Into<String>) -> Result<T, HttpError> {
        self.ok_or_else(|| abort(status, message))
    }

    fn or_404(self) -> Result<T, HttpError> {
        self.or_abort(404, "Not Found")
    }
}
