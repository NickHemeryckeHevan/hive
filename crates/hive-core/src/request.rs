use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, Method, Uri, Version};
use serde::de::DeserializeOwned;

use crate::app::AppInner;
use crate::context::{Config, Cookies, G, TypeMap};
use crate::error::HttpError;
use crate::response::Body;
use crate::router::UrlFor;

/// Non-body metadata and request-scoped state available to `FromRequestParts` extractors.
pub struct RequestParts {
    pub method: Method,
    pub uri: Uri,
    pub version: Version,
    pub headers: HeaderMap,
    pub path_params: HashMap<String, String>,
    pub endpoint: Option<String>,
    pub blueprint: Option<String>,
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
        HookContext {
            method: self.method.clone(),
            uri: self.uri.clone(),
            headers: self.headers.clone(),
            path_params: self.path_params.clone(),
            endpoint: self.endpoint.clone(),
            blueprint: self.blueprint.clone(),
            g: self.g.clone(),
            cookies: self.cookies.clone(),
            extensions: self.extensions.clone(),
            app: Arc::clone(&self.app),
        }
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

    pub async fn into_bytes(self) -> Result<Bytes, HttpError> {
        let limit = self.parts.app.config.max_content_length();
        self.body
            .collect_bytes(limit)
            .await
            .map_err(|e| HttpError::payload_too_large(e.to_string()))
    }

    pub async fn json<T: DeserializeOwned>(self) -> Result<T, HttpError> {
        let bytes = self.into_bytes().await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| HttpError::bad_request(format!("invalid JSON body: {e}")))
    }
}

/// Cloneable request context passed to `before_request`, `after_request`,
/// `teardown_request`, and `error_handler` callbacks without lifetime friction.
#[derive(Clone)]
pub struct HookContext {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub path_params: HashMap<String, String>,
    pub endpoint: Option<String>,
    pub blueprint: Option<String>,
    pub g: G,
    pub cookies: Cookies,
    pub extensions: TypeMap,
    pub app: Arc<AppInner>,
}

impl HookContext {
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

    /// One query-string value, like Flask's `request.args.get(name)`.
    pub fn arg(&self, name: &str) -> Option<String> {
        serde_urlencoded::from_str::<Vec<(String, String)>>(self.uri.query().unwrap_or(""))
            .ok()?
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }

    /// The whole query string parsed into `T`, like Flask's `request.args`.
    pub fn args<T: DeserializeOwned>(&self) -> Result<T, HttpError> {
        serde_urlencoded::from_str(self.uri.query().unwrap_or(""))
            .map_err(|e| HttpError::bad_request(format!("invalid query string: {e}")))
    }
}
