use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cookie::{Cookie, SameSite, time::Duration as CookieDuration};
use hive_core::{
    App, BoxFuture, Component, FromRequestParts, HookContext, HttpError, RequestParts,
};
use hmac::{Hmac, Mac};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

const FLASHES_KEY: &str = "_flashes";

/// A single Flask-style flashed message (`flash("category", "message")`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashMessage {
    pub category: String,
    pub message: String,
}

/// Pluggable async session store trait for future server-side backends (Redis, SQL, Turso, etc.).
pub trait SessionStore: Send + Sync + 'static {
    fn load<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<HashMap<String, Value>>, HttpError>>;
    fn save<'a>(
        &'a self,
        id: &'a str,
        data: &'a HashMap<String, Value>,
    ) -> BoxFuture<'a, Result<(), HttpError>>;
    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>>;
}

/// ItsDangerous-inspired timestamped HMAC-SHA256 cookie signer with secret key rotation.
#[derive(Clone)]
pub struct CookieSigner {
    primary_key: Vec<u8>,
    fallback_keys: Vec<Vec<u8>>,
    max_age_secs: Option<u64>,
}

impl CookieSigner {
    pub fn new(primary_key: impl AsRef<[u8]>) -> Self {
        Self {
            primary_key: primary_key.as_ref().to_vec(),
            fallback_keys: Vec::new(),
            max_age_secs: Some(31 * 24 * 60 * 60),
        }
    }

    pub fn with_fallback_keys(mut self, keys: Vec<String>) -> Self {
        self.fallback_keys = keys.into_iter().map(|k| k.into_bytes()).collect();
        self
    }

    pub fn with_max_age_secs(mut self, secs: Option<u64>) -> Self {
        self.max_age_secs = secs;
        self
    }

    /// Sign a JSON payload into `<b64_payload>.<unix_ts>.<b64_mac>`.
    pub fn sign(&self, data: &HashMap<String, Value>) -> Result<String, HttpError> {
        let json = serde_json::to_vec(data)
            .map_err(|e| HttpError::internal(format!("session encode error: {e}")))?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(json);
        let ts = now_unix_secs();
        let signing_input = format!("{payload_b64}.{ts}");
        let mac = compute_mac(&self.primary_key, signing_input.as_bytes())?;
        let mac_b64 = URL_SAFE_NO_PAD.encode(mac);
        Ok(format!("{signing_input}.{mac_b64}"))
    }

    /// Verify signature (primary key first, then fallbacks) and expiration timestamp.
    pub fn verify(&self, token: &str) -> Option<HashMap<String, Value>> {
        let mut parts = token.splitn(3, '.');
        let payload_b64 = parts.next()?;
        let ts_str = parts.next()?;
        let mac_b64 = parts.next()?;

        let ts: u64 = ts_str.parse().ok()?;
        if let Some(max_age) = self.max_age_secs {
            let now = now_unix_secs();
            if now.saturating_sub(ts) > max_age {
                return None;
            }
        }

        let provided_mac = URL_SAFE_NO_PAD.decode(mac_b64).ok()?;
        let signing_input = format!("{payload_b64}.{ts_str}");

        let valid = std::iter::once(&self.primary_key)
            .chain(self.fallback_keys.iter())
            .any(|key| {
                compute_mac(key, signing_input.as_bytes())
                    .map(|expected| {
                        expected.len() == provided_mac.len()
                            && bool::from(expected.ct_eq(&provided_mac))
                    })
                    .unwrap_or(false)
            });

        if !valid {
            return None;
        }

        let raw_json = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
        serde_json::from_slice::<HashMap<String, Value>>(&raw_json).ok()
    }
}

fn compute_mac(key: &[u8], data: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|e| HttpError::internal(format!("HMAC key error: {e}")))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Configuration component for Hive's signed cookie sessions.
///
/// Register via `App::new().with(SessionConfig::new("my-secret-key"))`.
#[derive(Clone)]
pub struct SessionConfig {
    pub secret_key: String,
    pub fallback_keys: Vec<String>,
    pub cookie_name: String,
    pub path: String,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: SameSite,
    pub max_age_secs: Option<u64>,
}

impl SessionConfig {
    pub fn new(secret_key: impl Into<String>) -> Self {
        Self {
            secret_key: secret_key.into(),
            fallback_keys: Vec::new(),
            cookie_name: "hive_session".to_string(),
            path: "/".to_string(),
            http_only: true,
            secure: false,
            same_site: SameSite::Lax,
            max_age_secs: Some(31 * 24 * 60 * 60),
        }
    }

    pub fn cookie_name(mut self, name: impl Into<String>) -> Self {
        self.cookie_name = name.into();
        self
    }

    pub fn secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    pub fn http_only(mut self, http_only: bool) -> Self {
        self.http_only = http_only;
        self
    }

    pub fn same_site(mut self, same_site: SameSite) -> Self {
        self.same_site = same_site;
        self
    }

    pub fn max_age_secs(mut self, secs: Option<u64>) -> Self {
        self.max_age_secs = secs;
        self
    }

    pub fn fallback_keys(mut self, keys: Vec<String>) -> Self {
        self.fallback_keys = keys;
        self
    }

    fn build_cookie(&self, value: String) -> Cookie<'static> {
        let mut builder = Cookie::build((self.cookie_name.clone(), value))
            .path(self.path.clone())
            .http_only(self.http_only)
            .secure(self.secure)
            .same_site(self.same_site);

        if let Some(secs) = self.max_age_secs {
            builder = builder.max_age(CookieDuration::seconds(secs as i64));
        }

        builder.build()
    }
}

impl Component for SessionConfig {
    fn register(self, app: App) -> App {
        let signer = Arc::new(
            CookieSigner::new(&self.secret_key)
                .with_fallback_keys(self.fallback_keys.clone())
                .with_max_age_secs(self.max_age_secs),
        );
        let cfg_before = self.clone();
        let signer_before = Arc::clone(&signer);
        let cfg_after = self.clone();
        let signer_after = Arc::clone(&signer);

        app.state(self)
            .state(signer)
            .before_request(move |ctx: HookContext| {
                let cfg = cfg_before.clone();
                let signer = Arc::clone(&signer_before);
                async move {
                    let initial = ctx
                        .cookies
                        .get(&cfg.cookie_name)
                        .and_then(|raw| signer.verify(raw))
                        .unwrap_or_default();
                    let session = Session::from_map(initial);
                    ctx.extensions.insert(session);
                    Ok(None)
                }
            })
            .after_request(move |ctx: HookContext, resp| {
                let cfg = cfg_after.clone();
                let signer = Arc::clone(&signer_after);
                async move {
                    if let Some(session) = ctx.extensions.get::<Session>() {
                        if session.is_cleared() {
                            ctx.cookies.remove(cfg.cookie_name.clone());
                        } else if session.is_dirty() {
                            let data = session.snapshot();
                            let token = signer.sign(&data)?;
                            ctx.cookies.add(cfg.build_cookie(token));
                        }
                    }
                    Ok(resp)
                }
            })
    }
}

#[derive(Default)]
struct SessionInner {
    data: HashMap<String, Value>,
    dirty: bool,
    cleared: bool,
}

/// Request-scoped signed cookie session extractor (analogous to Flask's `flask.session`).
#[derive(Clone, Default)]
pub struct Session {
    inner: Arc<RwLock<SessionInner>>,
}

impl Session {
    pub fn from_map(data: HashMap<String, Value>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(SessionInner {
                data,
                dirty: false,
                cleared: false,
            })),
        }
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let guard = self.inner.read().ok()?;
        let val = guard.data.get(key)?.clone();
        serde_json::from_value(val).ok()
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get::<String>(key)
    }

    pub fn set<T: Serialize>(&self, key: impl Into<String>, value: T) -> Result<(), HttpError> {
        let json_val = serde_json::to_value(value)
            .map_err(|e| HttpError::internal(format!("session value serialize error: {e}")))?;
        if let Ok(mut guard) = self.inner.write() {
            guard.data.insert(key.into(), json_val);
            guard.dirty = true;
            guard.cleared = false;
        }
        Ok(())
    }

    pub fn remove(&self, key: &str) -> Option<Value> {
        let mut guard = self.inner.write().ok()?;
        let removed = guard.data.remove(key);
        if removed.is_some() {
            guard.dirty = true;
        }
        removed
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.write() {
            guard.data.clear();
            guard.dirty = true;
            guard.cleared = true;
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.inner.read().map(|g| g.dirty).unwrap_or(false)
    }

    pub fn is_cleared(&self) -> bool {
        self.inner.read().map(|g| g.cleared).unwrap_or(false)
    }

    pub fn snapshot(&self) -> HashMap<String, Value> {
        self.inner
            .read()
            .map(|g| g.data.clone())
            .unwrap_or_default()
    }

    /// Push a Flask-style flash message into the session (`flash(category, message)`).
    pub fn flash(&self, category: impl Into<String>, message: impl Into<String>) {
        if let Ok(mut guard) = self.inner.write() {
            let mut flashes: Vec<FlashMessage> = guard
                .data
                .get(FLASHES_KEY)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            flashes.push(FlashMessage {
                category: category.into(),
                message: message.into(),
            });
            if let Ok(val) = serde_json::to_value(flashes) {
                guard.data.insert(FLASHES_KEY.to_string(), val);
                guard.dirty = true;
                guard.cleared = false;
            }
        }
    }

    /// Convenience flash with default `"message"` category.
    pub fn flash_info(&self, message: impl Into<String>) {
        self.flash("message", message);
    }

    /// Consume and return all flashed messages (analogous to Flask's `get_flashed_messages()`).
    pub fn take_flashed_messages(&self) -> Vec<FlashMessage> {
        let Ok(mut guard) = self.inner.write() else {
            return Vec::new();
        };
        let Some(raw) = guard.data.remove(FLASHES_KEY) else {
            return Vec::new();
        };
        guard.dirty = true;
        serde_json::from_value::<Vec<FlashMessage>>(raw).unwrap_or_default()
    }
}

/// The current request's session, like Flask's `session`.
///
/// # Panics
/// Outside a request, or when the app has no `.with(SessionConfig::new(...))`.
pub fn session() -> Session {
    try_session().expect(
        "hive::session() needs a request and the session component: add `.with(SessionConfig::new(...))` to App",
    )
}

/// The current request's session, or `None` outside a request or without the session component.
pub fn try_session() -> Option<Session> {
    hive_core::try_request()?
        .extensions
        .get::<Session>()
        .map(|s| (*s).clone())
}

/// `flash!("success", "Welcome back, {}!", name)` or `flash!("Saved")` (category `"message"`),
/// like Flask's `flash()`.
#[macro_export]
macro_rules! flash {
    ($msg:literal) => {
        $crate::session().flash("message", ::std::format!($msg))
    };
    ($category:expr, $($msg:tt)+) => {
        $crate::session().flash($category, ::std::format!($($msg)+))
    };
}

impl FromRequestParts for Session {
    fn from_request_parts(parts: &mut RequestParts) -> BoxFuture<'_, Result<Self, HttpError>> {
        let existing = parts.extensions.get::<Session>().map(|s| (*s).clone());
        Box::pin(async move {
            existing.ok_or_else(|| {
                HttpError::internal(
                    "Session middleware not registered; add `.with(SessionConfig::new(...))` to App",
                )
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_verify_and_tamper_detection() {
        let signer = CookieSigner::new("primary-secret-key");
        let mut data = HashMap::new();
        data.insert("user".into(), Value::String("nick".into()));

        let token = signer.sign(&data).unwrap();
        let decoded = signer.verify(&token).expect("valid token");
        assert_eq!(decoded.get("user").unwrap(), "nick");

        // Tamper with payload
        let mut tampered = token.clone();
        tampered.push('x');
        assert!(signer.verify(&tampered).is_none());

        // Key rotation: verify old token with new primary + old fallback
        let rotated = CookieSigner::new("new-secret-key")
            .with_fallback_keys(vec!["primary-secret-key".into()]);
        assert_eq!(rotated.verify(&token).unwrap().get("user").unwrap(), "nick");
    }

    #[test]
    fn flash_messages_consume_once() {
        let session = Session::default();
        session.flash("success", "Saved!");
        session.flash_info("Welcome");

        let msgs = session.take_flashed_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].category, "success");
        assert_eq!(msgs[0].message, "Saved!");
        assert!(session.take_flashed_messages().is_empty());
    }
}
