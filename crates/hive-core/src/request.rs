use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, Uri, Version, header};
use serde::de::DeserializeOwned;

use crate::app::AppInner;
use crate::context::{Config, Cookies, G, TypeMap};
use crate::error::HttpError;
use crate::response::Body;
use crate::router::UrlFor;
use crate::schema::checked;

/// Address of the socket peer. The server puts it in the request's `http::Extensions`;
/// tests may do the same.
#[derive(Debug, Clone, Copy)]
pub struct PeerAddr(pub SocketAddr);

pub(crate) struct RequestId(pub String);

/// Non-body metadata and request-scoped state available to `FromRequestParts` extractors.
pub struct RequestParts {
    pub method: Method,
    pub uri: Uri,
    pub version: Version,
    pub headers: HeaderMap,
    pub path_params: HashMap<String, String>,
    pub endpoint: Option<String>,
    pub blueprint: Option<String>,
    /// See [`RequestInfo::remote_addr`].
    pub remote_addr: Option<IpAddr>,
    pub g: G,
    pub cookies: Cookies,
    pub extensions: TypeMap,
    pub app: Arc<AppInner>,
}

impl RequestParts {
    pub fn path(&self) -> &str {
        self.uri.path()
    }

    pub fn query_string(&self) -> Option<&str> {
        self.uri.query()
    }

    pub fn path_param(&self, name: &str) -> Option<&str> {
        self.path_params.get(name).map(String::as_str)
    }

    pub fn config(&self) -> &Config {
        &self.app.config
    }

    pub fn state<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.app.state.get::<T>()
    }

    pub fn url_for(&self) -> UrlFor {
        UrlFor(self.app.router.registry())
    }

    pub fn to_hook_context(&self) -> HookContext {
        HookContext(Arc::new(RequestInfo {
            method: self.method.clone(),
            uri: self.uri.clone(),
            headers: self.headers.clone(),
            path_params: self.path_params.clone(),
            endpoint: self.endpoint.clone(),
            blueprint: self.blueprint.clone(),
            remote_addr: self.remote_addr,
            g: self.g.clone(),
            cookies: self.cookies.clone(),
            extensions: self.extensions.clone(),
            app: Arc::clone(&self.app),
        }))
    }
}

/// Incoming HTTP request passed into Hive handlers.
pub struct Request {
    pub parts: RequestParts,
    pub body: Body,
}

impl Request {
    pub fn new(parts: RequestParts, body: Body) -> Self {
        Self { parts, body }
    }

    pub fn method(&self) -> &Method {
        &self.parts.method
    }

    pub fn uri(&self) -> &Uri {
        &self.parts.uri
    }

    pub fn path(&self) -> &str {
        self.parts.path()
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.parts.headers
    }

    pub fn g(&self) -> &G {
        &self.parts.g
    }

    pub fn cookies(&self) -> &Cookies {
        &self.parts.cookies
    }

    pub fn into_parts(self) -> (RequestParts, Body) {
        (self.parts, self.body)
    }

    /// The `Content-Type` without parameters, in lower case (`"application/json"`).
    pub fn mimetype(&self) -> Option<String> {
        let raw = self
            .parts
            .headers
            .get(header::CONTENT_TYPE)?
            .to_str()
            .ok()?;
        Some(raw.split(';').next()?.trim().to_ascii_lowercase())
    }

    /// Read the body: 413 above `MAX_CONTENT_LENGTH` bytes, 408 when the client stops sending
    /// for `BODY_TIMEOUT` seconds, 400 when it breaks off.
    pub async fn into_bytes(self) -> Result<Bytes, HttpError> {
        let config = &self.parts.app.config;
        let idle = Duration::from_secs(config.body_timeout());
        self.body
            .collect_limited(config.max_content_length(), Some(idle))
            .await
    }

    /// Parse a JSON body. Like Flask, the request must say it is JSON (415 otherwise).
    pub async fn json<T: DeserializeOwned + 'static>(self) -> Result<T, HttpError> {
        let is_json = self
            .mimetype()
            .is_some_and(|m| m == "application/json" || m.ends_with("+json"));
        if !is_json {
            return Err(HttpError::unsupported_media_type(
                "expected a JSON body with Content-Type: application/json",
            ));
        }
        let bytes = self.into_bytes().await?;
        parse_json(&bytes)
    }
}

/// Read JSON and check the rules of its type. An error names the field it is about.
fn parse_json<T: DeserializeOwned + 'static>(raw: &[u8]) -> Result<T, HttpError> {
    let mut json = serde_json::Deserializer::from_slice(raw);
    let value = serde_path_to_error::deserialize(&mut json).map_err(|e| {
        let path = e.path().to_string();
        unreadable("JSON body", &path, &e.inner().to_string())
    })?;
    json.end()
        .map_err(|e| HttpError::bad_request(format!("invalid JSON body: {e}")))?;
    checked(value)
}

/// Read `a=1&b=2` (a form or query string) and check the rules of its type.
pub(crate) fn parse_pairs<T: DeserializeOwned + 'static>(
    raw: &[u8],
    what: &str,
) -> Result<T, HttpError> {
    let pairs = serde_urlencoded::Deserializer::new(form_urlencoded::parse(raw));
    let value = serde_path_to_error::deserialize(pairs)
        .map_err(|e| unreadable(what, &e.path().to_string(), &e.inner().to_string()))?;
    checked(value)
}

fn unreadable(what: &str, path: &str, problem: &str) -> HttpError {
    let at = if path == "." { "" } else { path };
    let missing = problem
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split_once('`'));
    let (field, text) = match missing {
        Some((name, _)) if at.is_empty() => (name.to_string(), "is required"),
        Some((name, _)) => (format!("{at}.{name}"), "is required"),
        None => (at.to_string(), problem),
    };
    let err = HttpError::bad_request(match at {
        "" => format!("invalid {what}: {problem}"),
        _ => format!("invalid {what}: {at}: {problem}"),
    });
    if field.is_empty() {
        return err;
    }
    // Where in the text it was says nothing to someone filling in a form.
    let text = text.split(" at line ").next().unwrap_or(text);
    err.with_fields(vec![(field, text.to_string())])
}

/// What is known about a request apart from its body. Read it through `hive::request()` or the
/// [`HookContext`] a hook gets.
pub struct RequestInfo {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub path_params: HashMap<String, String>,
    pub endpoint: Option<String>,
    pub blueprint: Option<String>,
    /// The visitor's IP address, like Flask's `request.remote_addr`. Behind reverse proxies set
    /// the config value `TRUSTED_PROXIES` to how many there are; only then is
    /// `X-Forwarded-For` believed (anyone can send that header).
    pub remote_addr: Option<IpAddr>,
    pub g: G,
    pub cookies: Cookies,
    pub extensions: TypeMap,
    pub app: Arc<AppInner>,
}

/// The current request, as passed to hooks and returned by `hive::request()`.
/// Cheap to clone; its fields are those of [`RequestInfo`].
#[derive(Clone)]
pub struct HookContext(Arc<RequestInfo>);

impl Deref for HookContext {
    type Target = RequestInfo;
    fn deref(&self) -> &RequestInfo {
        &self.0
    }
}

impl RequestInfo {
    pub fn path(&self) -> &str {
        self.uri.path()
    }

    pub fn config(&self) -> &Config {
        &self.app.config
    }

    pub fn state<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.app.state.get::<T>()
    }

    pub fn url_for(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<String, HttpError> {
        self.app.router.registry().url_for(endpoint, params)
    }

    /// The app's endpoint registry (what `url_for` builds from).
    pub fn app_router_registry(&self) -> Arc<crate::router::EndpointRegistry> {
        self.app.router.registry()
    }

    /// A request header as text, like Flask's `request.headers.get(name)`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// A cookie the client sent, like Flask's `request.cookies.get(name)`.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies.get(name)
    }

    /// Host (and port) the client asked for, like Flask's `request.host`.
    pub fn host(&self) -> Option<&str> {
        self.header("host")
            .or_else(|| self.uri.authority().map(|a| a.as_str()))
    }

    /// One query-string value, like Flask's `request.args.get(name)`.
    pub fn arg(&self, name: &str) -> Option<String> {
        serde_urlencoded::from_str::<Vec<(String, String)>>(self.uri.query().unwrap_or(""))
            .ok()?
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }

    /// The whole query string parsed into `T`, like Flask's `request.args`.
    pub fn args<T: DeserializeOwned + 'static>(&self) -> Result<T, HttpError> {
        parse_pairs(self.uri.query().unwrap_or("").as_bytes(), "query string")
    }

    /// The id of this request in the log; only with [`RequestLog`](crate::RequestLog).
    pub fn id(&self) -> Option<String> {
        self.extensions.get::<RequestId>().map(|id| id.0.clone())
    }

    /// Whether the visitor's browser wants a web page rather than JSON.
    pub fn wants_html(&self) -> bool {
        self.header("accept")
            .is_some_and(|a| a.contains("text/html"))
    }
}

/// The visitor's address: the socket peer, or with `trusted` proxies in front the
/// `X-Forwarded-For` entry the outermost trusted proxy wrote.
pub(crate) fn client_ip(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    trusted: usize,
) -> Option<IpAddr> {
    let peer = peer.map(|p| p.ip().to_canonical());
    if trusted == 0 {
        return peer;
    }
    let hops: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    hops.len()
        .checked_sub(trusted)
        .and_then(|i| hops.get(i))
        .and_then(|hop| {
            hop.parse::<IpAddr>()
                .ok()
                .or_else(|| hop.parse::<SocketAddr>().ok().map(|a| a.ip()))
        })
        .map(|ip| ip.to_canonical())
        .or(peer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_only_counts_behind_trusted_proxies() {
        let peer: SocketAddr = "10.0.0.1:99".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "6.6.6.6, 1.2.3.4".parse().unwrap());
        let ip = |n| client_ip(Some(peer), &h, n).unwrap().to_string();
        assert_eq!(ip(0), "10.0.0.1");
        assert_eq!(ip(1), "1.2.3.4", "6.6.6.6 was typed by the visitor");
        assert_eq!(ip(2), "6.6.6.6");
        assert_eq!(ip(3), "10.0.0.1");
    }
}
