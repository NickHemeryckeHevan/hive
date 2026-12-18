use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, RwLock};

use cookie::Cookie;
use http::HeaderMap;
use serde_json::Value;

use crate::error::HiveError;

/// Thread-safe heterogeneous type map (used for App state and request extensions).
#[derive(Default, Clone)]
pub struct TypeMap {
    inner: Arc<RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>>,
}

impl TypeMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert<T: Send + Sync + 'static>(&self, value: T) {
        if let Ok(mut map) = self.inner.write() {
            map.insert(TypeId::of::<T>(), Arc::new(value));
        }
    }

    pub fn insert_arc<T: Send + Sync + 'static>(&self, value: Arc<T>) {
        if let Ok(mut map) = self.inner.write() {
            map.insert(TypeId::of::<T>(), value);
        }
    }

    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let map = self.inner.read().ok()?;
        map.get(&TypeId::of::<T>())
            .and_then(|v| Arc::clone(v).downcast::<T>().ok())
    }

    pub fn contains<T: Send + Sync + 'static>(&self) -> bool {
        self.inner
            .read()
            .map(|m| m.contains_key(&TypeId::of::<T>()))
            .unwrap_or(false)
    }

    pub fn remove<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let mut map = self.inner.write().ok()?;
        map.remove(&TypeId::of::<T>())
            .and_then(|v| v.downcast::<T>().ok())
    }
}

/// Request-scoped scratchpad (analogous to Flask's `flask.g`).
///
/// Supports both strongly-typed Rust values (`insert`/`get`) and string-keyed
/// JSON values (`set`/`set_str`/`values`) that are automatically exposed to templates.
#[derive(Clone, Default)]
pub struct G {
    typed: TypeMap,
    values: Arc<RwLock<HashMap<String, Value>>>,
}

impl G {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a strongly-typed value for the duration of this request.
    pub fn insert<T: Send + Sync + 'static>(&self, value: T) {
        self.typed.insert(value);
    }

    /// Retrieve a strongly-typed value stored during this request.
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.typed.get::<T>()
    }

    /// Store a JSON-serializable value by string key (also visible in templates as `g.<key>`).
    pub fn set(&self, key: impl Into<String>, value: impl Into<Value>) {
        if let Ok(mut map) = self.values.write() {
            map.insert(key.into(), value.into());
        }
    }

    /// Convenience helper for storing a string value in `g`.
    pub fn set_str(&self, key: impl Into<String>, value: impl Into<String>) {
        self.set(key, Value::String(value.into()));
    }

    /// Read a string-keyed JSON value from `g`.
    pub fn get_value(&self, key: &str) -> Option<Value> {
        self.values.read().ok()?.get(key).cloned()
    }

    /// Snapshot all string-keyed values (used by template engines).
    pub fn values(&self) -> HashMap<String, Value> {
        self.values.read().map(|m| m.clone()).unwrap_or_default()
    }
}

/// Layered application configuration (analogous to Flask's `app.config`).
#[derive(Clone, Debug)]
pub struct Config {
    values: Arc<HashMap<String, Value>>,
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

impl Config {
    /// Create a default configuration with sensible Flask-like defaults.
    ///
    /// Values Hive itself reads: `DEBUG` (also the environment variable `HIVE_DEBUG`),
    /// `SECRET_KEY`, `MAX_CONTENT_LENGTH` (bytes), `BODY_TIMEOUT`, `HEADER_TIMEOUT` and
    /// `SHUTDOWN_TIMEOUT` (seconds), `TRUSTED_PROXIES` (how many reverse proxies are in front)
    /// and `TRUSTED_ORIGINS` (other sites that may post to this one).
    pub fn new() -> Self {
        let mut map = HashMap::new();
        let debug = std::env::var("HIVE_DEBUG").is_ok_and(|v| is_truthy(&v));
        map.insert("DEBUG".into(), Value::Bool(debug));
        map.insert("TESTING".into(), Value::Bool(false));
        // 16 MiB default max body size (matches Flask's common default)
        map.insert(
            "MAX_CONTENT_LENGTH".into(),
            Value::from(16 * 1024 * 1024_u64),
        );
        Self {
            values: Arc::new(map),
        }
    }

    /// Load configuration from a TOML file, overlaying on top of defaults.
    pub fn from_toml_file(path: impl AsRef<Path>) -> Result<Self, HiveError> {
        let raw = std::fs::read_to_string(path.as_ref())
            .map_err(|e| HiveError::Config(format!("failed reading config file: {e}")))?;
        let parsed: toml::Value = toml::from_str(&raw)
            .map_err(|e| HiveError::Config(format!("invalid TOML config: {e}")))?;
        let json_val = serde_json::to_value(parsed)
            .map_err(|e| HiveError::Config(format!("config conversion error: {e}")))?;

        let mut cfg = Self::new();
        if let Value::Object(obj) = json_val {
            let map = Arc::make_mut(&mut cfg.values);
            for (k, v) in obj {
                map.insert(k.to_uppercase(), v);
            }
        }
        Ok(cfg)
    }

    /// Overlay environment variables starting with `prefix` (e.g., `"HIVE_"`).
    pub fn with_env_prefix(mut self, prefix: &str) -> Self {
        let map = Arc::make_mut(&mut self.values);
        for (k, v) in std::env::vars() {
            if let Some(stripped) = k.strip_prefix(prefix) {
                let parsed = if v.eq_ignore_ascii_case("true") {
                    Value::Bool(true)
                } else if v.eq_ignore_ascii_case("false") {
                    Value::Bool(false)
                } else {
                    match v.parse::<i64>() {
                        // Not "007": that is a text that happens to have digits.
                        Ok(num) if num.to_string() == v => Value::from(num),
                        _ => Value::String(v),
                    }
                };
                map.insert(stripped.to_uppercase(), parsed);
            }
        }
        self
    }

    /// Create configuration loaded from `HIVE_*` environment variables.
    pub fn from_env() -> Self {
        Self::new().with_env_prefix("HIVE_")
    }

    pub fn set(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        let map = Arc::make_mut(&mut self.values);
        map.insert(key.into().to_uppercase(), value.into());
        self
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(&key.to_uppercase())
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => Some(n.as_i64() != Some(0)),
            Value::String(s) => Some(is_truthy(s)),
            _ => None,
        }
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Value::as_i64)
    }

    pub fn get_usize(&self, key: &str) -> Option<usize> {
        self.get(key)
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
    }

    pub fn debug(&self) -> bool {
        self.get_bool("DEBUG").unwrap_or(false)
    }

    pub fn secret_key(&self) -> Option<&str> {
        self.get_str("SECRET_KEY")
    }

    pub fn max_content_length(&self) -> usize {
        self.get_usize("MAX_CONTENT_LENGTH")
            .unwrap_or(16 * 1024 * 1024)
    }

    /// Seconds a client may pause while sending a body.
    pub fn body_timeout(&self) -> u64 {
        self.get_usize("BODY_TIMEOUT").unwrap_or(30) as u64
    }

    /// Seconds a client gets to send the headers of its (next) request.
    pub fn header_timeout(&self) -> u64 {
        self.get_usize("HEADER_TIMEOUT").unwrap_or(30) as u64
    }

    /// Seconds running requests get to finish when the server stops.
    pub fn shutdown_timeout(&self) -> u64 {
        self.get_usize("SHUTDOWN_TIMEOUT").unwrap_or(30) as u64
    }

    /// Reverse proxies in front of the app whose `X-Forwarded-For` is believed.
    pub fn trusted_proxies(&self) -> usize {
        self.get_usize("TRUSTED_PROXIES").unwrap_or(0)
    }

    /// Other origins (`"https://app.example.com"`) allowed to change things here: a list, or
    /// one comma-separated text.
    pub fn trusted_origins(&self) -> Vec<String> {
        match self.get("TRUSTED_ORIGINS") {
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            Some(Value::String(s)) => s
                .split(',')
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn all(&self) -> &HashMap<String, Value> {
        &self.values
    }
}

fn is_truthy(raw: &str) -> bool {
    matches!(
        raw.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Shared application state extractor (analogous to Flask's `current_app` extensions).
#[derive(Debug)]
pub struct State<T>(pub Arc<T>);

impl<T> Clone for State<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Deref for State<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Request cookie jar with queued `Set-Cookie` mutations automatically flushed to the response.
#[derive(Clone, Default)]
pub struct Cookies {
    incoming: Arc<HashMap<String, String>>,
    outgoing: Arc<RwLock<Vec<Cookie<'static>>>>,
}

impl Cookies {
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let mut incoming = HashMap::new();
        for header_val in headers.get_all(http::header::COOKIE) {
            if let Ok(raw) = header_val.to_str() {
                for part in raw.split(';') {
                    if let Ok(c) = Cookie::parse_encoded(part.trim()) {
                        incoming.insert(c.name().to_string(), c.value().to_string());
                    }
                }
            }
        }
        Self {
            incoming: Arc::new(incoming),
            outgoing: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// Read a cookie sent by the client.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.incoming.get(name).map(String::as_str)
    }

    /// Queue a `Set-Cookie` header to be emitted on the response.
    pub fn add(&self, cookie: Cookie<'static>) {
        if let Ok(mut list) = self.outgoing.write() {
            list.retain(|existing| existing.name() != cookie.name());
            list.push(cookie);
        }
    }

    /// Queue a cookie deletion (`Max-Age=0`) on the response, for a cookie with path `/`.
    pub fn remove(&self, name: impl Into<String>) {
        self.remove_cookie(Cookie::build((name.into(), "")).path("/").build());
    }

    /// Delete a cookie that was set with its own path or domain: browsers only drop it when
    /// those are the same here.
    pub fn remove_cookie(&self, mut cookie: Cookie<'static>) {
        cookie.make_removal();
        self.add(cookie);
    }

    /// Drain all queued outgoing cookies so `App` can attach them to the final `Response`.
    pub fn outgoing_cookies(&self) -> Vec<Cookie<'static>> {
        self.outgoing
            .read()
            .map(|list| list.clone())
            .unwrap_or_default()
    }
}
