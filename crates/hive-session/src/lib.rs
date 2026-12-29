use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cookie::{Cookie, SameSite, time::Duration as CookieDuration};
use hive_core::{
    App, BoxFuture, Component, Config, CsrfProtect, FromRequestParts, HeaderValue, HookContext,
    HttpError, RequestParts, Response, header,
};
use hmac::{Hmac, Mac};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

mod store;

pub use store::{FileStore, MemoryStore, SessionData, SessionStore};

/// In the cookie of a server-side session: the id of the stored data.
const ID_KEY: &str = "_sid";
/// Browsers drop cookies above this size (name and value together).
const MAX_COOKIE: usize = 4093;

const FLASHES_KEY: &str = "_flashes";

/// A single Flask-style flashed message (`flash("category", "message")`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlashMessage {
    pub category: String,
    pub message: String,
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

/// Sessions, like Flask's `session`. Register via `App::new().with(SessionConfig::default())`.
///
/// The data is kept in a signed cookie: visitors can read it, but not change it, and it must stay
/// under 4 KB. With [`store`](Self::store) it stays on the server instead.
///
/// Sessions also switch on [`CsrfProtect`], so other sites can't act in the visitor's name.
#[derive(Clone)]
pub struct SessionConfig {
    /// Empty: use the config value `SECRET_KEY` or the environment variable `HIVE_SECRET_KEY`.
    pub secret_key: String,
    pub fallback_keys: Vec<String>,
    pub cookie_name: String,
    pub path: String,
    pub http_only: bool,
    /// Only send the cookie over https. Switch this on for a site that runs on https.
    pub secure: bool,
    pub same_site: SameSite,
    pub max_age_secs: Option<u64>,
    csrf: bool,
    store: Option<Arc<dyn SessionStore>>,
}

/// Takes the secret from the config value `SECRET_KEY` or the environment variable
/// `HIVE_SECRET_KEY`. With `DEBUG` on it may be missing; a random one is used then.
impl Default for SessionConfig {
    fn default() -> Self {
        Self::new("")
    }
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
            csrf: true,
            store: None,
        }
    }

    /// Keep the data on the server; the cookie then only holds an id. For data that is large or
    /// that visitors must not read, and so that logging out ends the session everywhere.
    ///
    /// [`MemoryStore`] forgets everything on restart, [`FileStore`] does not.
    pub fn store(mut self, store: impl SessionStore) -> Self {
        self.store = Some(Arc::new(store));
        self
    }

    /// `csrf(false)` switches off the [`CsrfProtect`] that comes with sessions.
    pub fn csrf(mut self, on: bool) -> Self {
        self.csrf = on;
        self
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
    fn register(mut self, mut app: App) -> App {
        if self.secret_key.is_empty() {
            self.secret_key = match secret_from_config(app.config_ref()) {
                Ok(Some(key)) => key,
                Ok(None) => {
                    app = app.note(
                        "no SECRET_KEY set: using a random one, so a restart logs everyone out",
                    );
                    format!("{}{}", Uuid::new_v4(), Uuid::new_v4())
                }
                Err(message) => return app.fail(message),
            };
        }
        if self.csrf {
            app = app.with(CsrfProtect);
        }

        let signer = Arc::new(
            CookieSigner::new(&self.secret_key)
                .with_fallback_keys(self.fallback_keys.clone())
                .with_max_age_secs(self.max_age_secs),
        );
        let open = Arc::new((self.clone(), Arc::clone(&signer)));
        let close = Arc::clone(&open);

        app.state(self)
            .state(signer)
            .before_request(move |ctx: HookContext| {
                let cfg = Arc::clone(&open);
                async move {
                    let session = cfg.0.open(&cfg.1, &ctx).await?;
                    ctx.extensions.insert(session);
                    Ok(None)
                }
            })
            .after_request(move |ctx: HookContext, resp| {
                let cfg = Arc::clone(&close);
                async move {
                    match ctx.extensions.get::<Session>() {
                        Some(session) => cfg.0.close(&cfg.1, &ctx, &session, resp).await,
                        None => Ok(resp),
                    }
                }
            })
    }
}

/// `None`: there is none, which is fine while `DEBUG` is on.
fn secret_from_config(config: &Config) -> Result<Option<String>, &'static str> {
    let key = config
        .secret_key()
        .map(str::to_string)
        .or_else(|| std::env::var("HIVE_SECRET_KEY").ok())
        .filter(|key| !key.is_empty());
    match key {
        Some(key) => Ok(Some(key)),
        None if config.debug() => Ok(None),
        None => Err(
            "sessions need a secret key: set the environment variable HIVE_SECRET_KEY (make one \
             with `openssl rand -hex 32`), or HIVE_DEBUG=1 while developing",
        ),
    }
}

impl SessionConfig {
    async fn open(&self, signer: &CookieSigner, ctx: &HookContext) -> Result<Session, HttpError> {
        let cookie = ctx.cookies.get(&self.cookie_name);
        let data = cookie
            .and_then(|raw| signer.verify(raw))
            .unwrap_or_default();
        let Some(store) = &self.store else {
            return Ok(Session::from_map(data));
        };
        let Some(id) = data.get(ID_KEY).and_then(Value::as_str) else {
            return Ok(Session::default());
        };
        // An id the store doesn't know (expired, logged out) is never used again.
        Ok(match store.load(id).await? {
            Some(data) => {
                let session = Session::from_map(data);
                session.write().stored_id = Some(id.to_string());
                session
            }
            None => Session::default(),
        })
    }

    async fn close(
        &self,
        signer: &CookieSigner,
        ctx: &HookContext,
        session: &Session,
        mut resp: Response,
    ) -> Result<Response, HttpError> {
        if session.accessed.load(Ordering::Relaxed) {
            // The page depends on who asks: caches must not hand it to others.
            resp = resp.append_header(header::VARY, HeaderValue::from_static("Cookie"));
        }
        let (data, old_id, renew) = {
            let inner = session.read();
            if !inner.dirty {
                return Ok(resp);
            }
            (inner.data.clone(), inner.stored_id.clone(), inner.renew_id)
        };

        if let (Some(store), Some(id)) = (&self.store, &old_id)
            && (renew || data.is_empty())
        {
            store.delete(id).await?;
        }
        if data.is_empty() {
            if ctx.cookies.get(&self.cookie_name).is_some() {
                // Same path as when it was set, otherwise the browser keeps it.
                ctx.cookies.remove_cookie(self.build_cookie(String::new()));
            }
            return Ok(resp);
        }

        let token = match &self.store {
            None => signer.sign(&data)?,
            Some(store) => {
                let id = old_id
                    .filter(|_| !renew)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let keep = self.max_age_secs.map(Duration::from_secs);
                store.save(&id, &data, keep).await?;
                signer.sign(&SessionData::from([(
                    ID_KEY.to_string(),
                    Value::String(id),
                )]))?
            }
        };
        if self.cookie_name.len() + token.len() > MAX_COOKIE {
            tracing::warn!(
                "the session cookie is {} bytes; browsers drop it above {MAX_COOKIE}. Keep less in \
                 the session, or keep it on the server: `.store(MemoryStore::new())`",
                token.len()
            );
        }
        ctx.cookies.add(self.build_cookie(token));
        Ok(resp)
    }
}

#[derive(Default)]
struct SessionInner {
    data: SessionData,
    dirty: bool,
    cleared: bool,
    /// Where a server-side session is stored.
    stored_id: Option<String>,
    /// Store it under a new id from now on.
    renew_id: bool,
}

/// Request-scoped session (analogous to Flask's `flask.session`). Get it with `session()`.
#[derive(Clone, Default)]
pub struct Session {
    inner: Arc<RwLock<SessionInner>>,
    accessed: Arc<AtomicBool>,
}

impl Session {
    pub fn from_map(data: SessionData) -> Self {
        let session = Self::default();
        session.write().data = data;
        session
    }

    fn read(&self) -> RwLockReadGuard<'_, SessionInner> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, SessionInner> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.accessed.store(true, Ordering::Relaxed);
        let val = self.read().data.get(key)?.clone();
        serde_json::from_value(val).ok()
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get::<String>(key)
    }

    pub fn set<T: Serialize>(&self, key: impl Into<String>, value: T) -> Result<(), HttpError> {
        let json_val = serde_json::to_value(value)
            .map_err(|e| HttpError::internal(format!("session value serialize error: {e}")))?;
        let mut inner = self.write();
        inner.data.insert(key.into(), json_val);
        inner.dirty = true;
        inner.cleared = false;
        Ok(())
    }

    pub fn remove(&self, key: &str) -> Option<Value> {
        let mut inner = self.write();
        let removed = inner.data.remove(key);
        inner.dirty |= removed.is_some();
        removed
    }

    /// Forget everything, for logging out.
    pub fn clear(&self) {
        let mut inner = self.write();
        inner.data.clear();
        inner.dirty = true;
        inner.cleared = true;
        inner.renew_id = true;
    }

    /// Keep the data but give a server-side session a new id. Do this when someone logs in, so
    /// an id that leaked before is worthless.
    pub fn regenerate(&self) {
        let mut inner = self.write();
        inner.dirty = true;
        inner.renew_id = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.read().dirty
    }

    pub fn is_cleared(&self) -> bool {
        self.read().cleared
    }

    pub fn snapshot(&self) -> SessionData {
        self.accessed.store(true, Ordering::Relaxed);
        self.read().data.clone()
    }

    /// Push a Flask-style flash message into the session (`flash(category, message)`).
    pub fn flash(&self, category: impl Into<String>, message: impl Into<String>) {
        let mut inner = self.write();
        let message = serde_json::json!({
            "category": category.into(),
            "message": message.into(),
        });
        match inner.data.get_mut(FLASHES_KEY) {
            Some(Value::Array(list)) => list.push(message),
            _ => {
                inner
                    .data
                    .insert(FLASHES_KEY.to_string(), Value::Array(vec![message]));
            }
        }
        inner.dirty = true;
        inner.cleared = false;
    }

    /// Convenience flash with default `"message"` category.
    pub fn flash_info(&self, message: impl Into<String>) {
        self.flash("message", message);
    }

    /// Consume and return all flashed messages (analogous to Flask's `get_flashed_messages()`).
    pub fn take_flashed_messages(&self) -> Vec<FlashMessage> {
        self.accessed.store(true, Ordering::Relaxed);
        let mut inner = self.write();
        let Some(raw) = inner.data.remove(FLASHES_KEY) else {
            return Vec::new();
        };
        inner.dirty = true;
        serde_json::from_value(raw).unwrap_or_default()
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
        data.insert("user".into(), Value::String("robin".into()));

        let token = signer.sign(&data).unwrap();
        let decoded = signer.verify(&token).expect("valid token");
        assert_eq!(decoded.get("user").unwrap(), "robin");

        // Tamper with payload
        let mut tampered = token.clone();
        tampered.push('x');
        assert!(signer.verify(&tampered).is_none());

        // Key rotation: verify old token with new primary + old fallback
        let rotated = CookieSigner::new("new-secret-key")
            .with_fallback_keys(vec!["primary-secret-key".into()]);
        assert_eq!(
            rotated.verify(&token).unwrap().get("user").unwrap(),
            "robin"
        );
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
