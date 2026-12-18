use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use bytes::Bytes;
use cookie::Cookie;
use hive_core::{App, Body, CompiledApp, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use http::header;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// In-process HTTP test client (analogous to Flask's `app.test_client()`).
///
/// Executes requests directly against [`CompiledApp`] without opening any TCP sockets,
/// and automatically persists cookies across requests.
#[derive(Clone)]
pub struct TestClient {
    app: CompiledApp,
    cookies: Arc<RwLock<HashMap<String, String>>>,
}

impl TestClient {
    pub fn new(app: CompiledApp) -> Self {
        Self {
            app,
            cookies: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn from_app(app: App) -> Self {
        Self::new(
            app.build()
                .expect("failed to build Hive app for TestClient"),
        )
    }

    pub fn app(&self) -> &CompiledApp {
        &self.app
    }

    pub fn clear_cookies(&self) {
        if let Ok(mut jar) = self.cookies.write() {
            jar.clear();
        }
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.read().ok()?.get(name).cloned()
    }

    pub fn request(&self, method: Method, uri: impl Into<String>) -> TestRequestBuilder {
        TestRequestBuilder {
            client: self.clone(),
            method,
            uri: uri.into(),
            headers: HeaderMap::new(),
            body: Body::empty(),
        }
    }

    pub fn get(&self, uri: impl Into<String>) -> TestRequestBuilder {
        self.request(Method::GET, uri)
    }

    pub fn post(&self, uri: impl Into<String>) -> TestRequestBuilder {
        self.request(Method::POST, uri)
    }

    pub fn put(&self, uri: impl Into<String>) -> TestRequestBuilder {
        self.request(Method::PUT, uri)
    }

    pub fn patch(&self, uri: impl Into<String>) -> TestRequestBuilder {
        self.request(Method::PATCH, uri)
    }

    pub fn delete(&self, uri: impl Into<String>) -> TestRequestBuilder {
        self.request(Method::DELETE, uri)
    }

    pub fn head(&self, uri: impl Into<String>) -> TestRequestBuilder {
        self.request(Method::HEAD, uri)
    }
}

pub struct TestRequestBuilder {
    client: TestClient,
    method: Method,
    uri: String,
    headers: HeaderMap,
    body: Body,
}

impl TestRequestBuilder {
    pub fn header(mut self, name: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        let name = HeaderName::from_bytes(name.as_ref().as_bytes()).expect("valid header name");
        let val = HeaderValue::from_str(value.as_ref()).expect("valid header value");
        self.headers.append(name, val);
        self
    }

    pub fn body(mut self, body: impl Into<Body>) -> Self {
        self.body = body.into();
        self
    }

    pub fn json<T: Serialize>(mut self, payload: &T) -> Self {
        let bytes = serde_json::to_vec(payload).expect("serialize test json payload");
        self.headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        self.body = Body::from(bytes);
        self
    }

    pub fn form<T: Serialize>(mut self, payload: &T) -> Self {
        let encoded = serde_urlencoded::to_string(payload).expect("serialize test form payload");
        self.headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        self.body = Body::from(encoded);
        self
    }

    pub async fn send(mut self) -> TestResponse {
        // Attach stored cookies unless caller explicitly provided a Cookie header.
        if !self.headers.contains_key(header::COOKIE)
            && let Ok(jar) = self.client.cookies.read()
            && !jar.is_empty()
        {
            let cookie_header: String = jar
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            if let Ok(val) = HeaderValue::from_str(&cookie_header) {
                self.headers.insert(header::COOKIE, val);
            }
        }

        let mut builder = http::Request::builder().method(self.method).uri(self.uri);
        if let Some(headers_mut) = builder.headers_mut() {
            *headers_mut = self.headers;
        }
        let req = builder.body(self.body).expect("valid test request");

        let resp = self.client.app.handle_http_request(req).await;
        let status = resp.status();
        let headers = resp.headers().clone();

        // Update persistent cookie jar from Set-Cookie headers.
        if let Ok(mut jar) = self.client.cookies.write() {
            for set_cookie in headers.get_all(header::SET_COOKIE) {
                if let Ok(raw) = set_cookie.to_str()
                    && let Ok(parsed) = Cookie::parse_encoded(raw)
                {
                    let is_removal = parsed
                        .max_age()
                        .map(|d| d.is_zero() || d.is_negative())
                        .unwrap_or(false);
                    if is_removal {
                        jar.remove(parsed.name());
                    } else {
                        jar.insert(parsed.name().to_string(), parsed.value().to_string());
                    }
                }
            }
        }

        let body = resp
            .into_body()
            .collect_bytes(64 * 1024 * 1024)
            .await
            .expect("collect test response body");

        TestResponse {
            status,
            headers,
            body,
        }
    }
}

/// Captured response returned by [`TestClient`].
#[derive(Debug, Clone)]
pub struct TestResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl TestResponse {
    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    pub fn bytes(&self) -> &Bytes {
        &self.body
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json<T: DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body).expect("parse test response as JSON")
    }

    pub fn assert_status(&self, expected: u16) -> &Self {
        assert_eq!(
            self.status.as_u16(),
            expected,
            "expected status {expected}, got {} with body: {}",
            self.status.as_u16(),
            self.text()
        );
        self
    }
}
