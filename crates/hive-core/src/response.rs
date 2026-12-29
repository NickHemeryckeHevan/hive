use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use cookie::Cookie;
use futures_util::TryStreamExt;
use http::header::{self, HeaderName, HeaderValue};
use http::{HeaderMap, StatusCode};
use http_body::{Body as HttpBody, Frame};
use http_body_util::{BodyExt, Empty, Full, StreamBody, combinators::BoxBody};
use serde::Serialize;

use crate::error::{HiveError, HttpError, abort};

/// Unified HTTP body supporting both buffered `Bytes` and async streaming.
pub struct Body {
    inner: BoxBody<Bytes, std::io::Error>,
}

impl Body {
    pub fn empty() -> Self {
        Self {
            inner: Empty::<Bytes>::new()
                .map_err(|never| match never {})
                .boxed(),
        }
    }

    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        Self {
            inner: Full::new(bytes.into())
                .map_err(|never| match never {})
                .boxed(),
        }
    }

    pub fn from_stream<S>(stream: S) -> Self
    where
        S: futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send + Sync + 'static,
    {
        let frame_stream = stream.map_ok(Frame::data);
        Self {
            inner: StreamBody::new(frame_stream).boxed(),
        }
    }

    pub fn from_hyper(incoming: hyper::body::Incoming) -> Self {
        Self {
            inner: incoming
                .map_err(|e| std::io::Error::other(e.to_string()))
                .boxed(),
        }
    }

    /// How many bytes this is, unless it is a stream.
    pub fn exact_size(&self) -> Option<u64> {
        self.inner.size_hint().exact()
    }

    /// Collect the full body into memory up to `max_bytes`.
    pub async fn collect_bytes(self, max_bytes: usize) -> Result<Bytes, HiveError> {
        self.collect_limited(max_bytes, None)
            .await
            .map_err(|e| HiveError::Http(e.message))
    }

    /// Collect the body: 413 above `max_bytes`, 408 after a pause longer than `idle`, 400 when
    /// the connection breaks.
    pub async fn collect_limited(
        mut self,
        max_bytes: usize,
        idle: Option<Duration>,
    ) -> Result<Bytes, HttpError> {
        let too_large = || {
            HttpError::payload_too_large(format!("request body exceeds limit of {max_bytes} bytes"))
        };
        if self.inner.size_hint().lower() > max_bytes as u64 {
            return Err(too_large());
        }
        let mut out = Vec::new();
        loop {
            let next = match idle {
                Some(limit) => tokio::time::timeout(limit, self.inner.frame())
                    .await
                    .map_err(|_| abort(408, "the request body took too long"))?,
                None => self.inner.frame().await,
            };
            let Some(frame) = next else { break };
            let frame = frame.map_err(|e| {
                HttpError::bad_request("the request body broke off").with_detail(e.to_string())
            })?;
            if let Ok(data) = frame.into_data() {
                if out.len().saturating_add(data.len()) > max_bytes {
                    return Err(too_large());
                }
                out.extend_from_slice(&data);
            }
        }
        Ok(Bytes::from(out))
    }
}

impl Default for Body {
    fn default() -> Self {
        Self::empty()
    }
}

impl From<&'static str> for Body {
    fn from(s: &'static str) -> Self {
        Self::from_bytes(Bytes::from_static(s.as_bytes()))
    }
}

impl From<String> for Body {
    fn from(s: String) -> Self {
        Self::from_bytes(Bytes::from(s))
    }
}

impl From<Vec<u8>> for Body {
    fn from(v: Vec<u8>) -> Self {
        Self::from_bytes(Bytes::from(v))
    }
}

impl From<Bytes> for Body {
    fn from(b: Bytes) -> Self {
        Self::from_bytes(b)
    }
}

impl HttpBody for Body {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// HTTP response wrapper returned by Hive route handlers.
pub struct Response {
    inner: http::Response<Body>,
}

impl Response {
    pub fn new(body: impl Into<Body>) -> Self {
        Self {
            inner: http::Response::new(body.into()),
        }
    }

    pub fn empty(status: StatusCode) -> Self {
        let mut resp = Self::new(Body::empty());
        *resp.status_mut() = status;
        resp
    }

    pub fn status(&self) -> StatusCode {
        self.inner.status()
    }

    pub fn status_mut(&mut self) -> &mut StatusCode {
        self.inner.status_mut()
    }

    pub fn headers(&self) -> &HeaderMap {
        self.inner.headers()
    }

    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        self.inner.headers_mut()
    }

    pub fn with_status(mut self, status: StatusCode) -> Self {
        *self.status_mut() = status;
        self
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers_mut().insert(name, value);
        self
    }

    /// Set a header from plain strings: `resp.header("x-api-version", "1")`.
    /// An invalid name or value is logged and skipped.
    pub fn header<K, V>(mut self, name: K, value: V) -> Self
    where
        K: TryInto<HeaderName>,
        V: TryInto<HeaderValue>,
    {
        self.set_header(name, value);
        self
    }

    /// In-place form of [`Response::header`].
    pub fn set_header<K, V>(&mut self, name: K, value: V)
    where
        K: TryInto<HeaderName>,
        V: TryInto<HeaderValue>,
    {
        match (name.try_into(), value.try_into()) {
            (Ok(n), Ok(v)) => {
                self.headers_mut().insert(n, v);
            }
            _ => tracing::warn!("skipped invalid response header"),
        }
    }

    pub fn append_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers_mut().append(name, value);
        self
    }

    pub fn add_cookie(&mut self, cookie: &Cookie<'_>) {
        if let Ok(val) = HeaderValue::from_str(&cookie.encoded().to_string()) {
            self.headers_mut().append(header::SET_COOKIE, val);
        }
    }

    pub fn into_body(self) -> Body {
        self.inner.into_body()
    }

    pub fn into_inner(self) -> http::Response<Body> {
        self.inner
    }

    pub fn from_inner(inner: http::Response<Body>) -> Self {
        Self { inner }
    }
}

/// Convert a handler return value into an HTTP [`Response`].
pub trait IntoResponse {
    fn into_response(self) -> Response;
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

impl IntoResponse for () {
    fn into_response(self) -> Response {
        Response::empty(StatusCode::OK)
    }
}

impl IntoResponse for StatusCode {
    fn into_response(self) -> Response {
        Response::empty(self)
    }
}

impl IntoResponse for &'static str {
    fn into_response(self) -> Response {
        Response::new(Body::from(self)).with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )
    }
}

impl IntoResponse for String {
    fn into_response(self) -> Response {
        Response::new(Body::from(self)).with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )
    }
}

impl IntoResponse for Bytes {
    fn into_response(self) -> Response {
        Response::new(Body::from(self)).with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        )
    }
}

impl IntoResponse for Vec<u8> {
    fn into_response(self) -> Response {
        Bytes::from(self).into_response()
    }
}

/// HTML response wrapper (`Content-Type: text/html; charset=utf-8`).
#[derive(Debug, Clone)]
pub struct Html<T>(pub T);

impl<T: Into<String>> IntoResponse for Html<T> {
    fn into_response(self) -> Response {
        Response::new(Body::from(self.0.into())).with_header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )
    }
}

/// JSON extractor & response wrapper (`Content-Type: application/json`).
#[derive(Debug, Clone)]
pub struct Json<T>(pub T);

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        match serde_json::to_vec(&self.0) {
            Ok(bytes) => Response::new(Body::from(bytes)).with_header(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            Err(err) => crate::error::HttpError::internal(format!("json serialize error: {err}"))
                .into_response(),
        }
    }
}

/// JSON with status 201, for something that was just made: `-> Reply<Created<Task>>`.
#[derive(Debug, Clone)]
pub struct Created<T>(pub T);

impl<T: Serialize> IntoResponse for Created<T> {
    fn into_response(self) -> Response {
        (Json(self.0), 201).into_response()
    }
}

/// Returning a `json!({...})` value sends JSON, like returning a dict in Flask.
impl IntoResponse for serde_json::Value {
    fn into_response(self) -> Response {
        Json(self).into_response()
    }
}

/// Flask-style `jsonify(...)` helper.
pub fn jsonify<T: Serialize>(value: T) -> Json<T> {
    Json(value)
}

/// HTTP Redirect response (analogous to Flask's `redirect()`).
#[derive(Debug, Clone)]
pub struct Redirect {
    status: StatusCode,
    location: String,
}

impl Redirect {
    /// 302 Found (matches Flask's default `redirect()`).
    pub fn to(location: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FOUND,
            location: location.into(),
        }
    }

    /// 303 See Other (recommended after POST).
    pub fn see_other(location: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SEE_OTHER,
            location: location.into(),
        }
    }

    /// 308 Permanent Redirect.
    pub fn permanent(location: impl Into<String>) -> Self {
        Self {
            status: StatusCode::PERMANENT_REDIRECT,
            location: location.into(),
        }
    }
}

impl IntoResponse for Redirect {
    fn into_response(self) -> Response {
        let mut resp = Response::empty(self.status);
        if let Ok(val) = HeaderValue::from_str(&self.location) {
            resp.headers_mut().insert(header::LOCATION, val);
        }
        resp
    }
}

/// Flask-style `redirect(url)` helper.
pub fn redirect(location: impl Into<String>) -> Redirect {
    Redirect::to(location)
}

// Tuple responses: Flask-style `(body, 201)`, `(body, 201, headers)`, and `(StatusCode, body)`.

impl<T: IntoResponse> IntoResponse for (T, u16) {
    fn into_response(self) -> Response {
        let mut resp = self.0.into_response();
        if let Ok(status) = StatusCode::from_u16(self.1) {
            *resp.status_mut() = status;
        }
        resp
    }
}

impl<T: IntoResponse> IntoResponse for (StatusCode, T) {
    fn into_response(self) -> Response {
        let mut resp = self.1.into_response();
        *resp.status_mut() = self.0;
        resp
    }
}

impl<T: IntoResponse> IntoResponse for (T, u16, HeaderMap) {
    fn into_response(self) -> Response {
        let mut resp = (self.0, self.1).into_response();
        for (k, v) in self.2 {
            if let Some(name) = k {
                resp.headers_mut().append(name, v);
            }
        }
        resp
    }
}

impl<T: IntoResponse> IntoResponse for (StatusCode, HeaderMap, T) {
    fn into_response(self) -> Response {
        let mut resp = self.2.into_response();
        *resp.status_mut() = self.0;
        for (k, v) in self.1 {
            if let Some(name) = k {
                resp.headers_mut().append(name, v);
            }
        }
        resp
    }
}
