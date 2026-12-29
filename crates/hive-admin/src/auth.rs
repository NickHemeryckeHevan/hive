//! Who may use the panel.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hive_core::{BoxFuture, Config, HttpError, abort, request};
use hive_session::session;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const SESSION_KEY: &str = "_admin";
const STAY_LOGGED_IN: u64 = 12 * 60 * 60;

const MAX_FAILURES: u32 = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);

pub(crate) type CheckLogin =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<bool, HttpError>> + Send + Sync>;
pub(crate) type FullRights = Arc<dyn Fn(String) -> BoxFuture<'static, bool> + Send + Sync>;
pub(crate) type Guard = Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// How people are let in.
#[derive(Clone)]
pub(crate) enum Access {
    /// One account: `ADMIN_USER` and `ADMIN_PASSWORD` from the configuration.
    Config,
    /// The panel's login page with the app's own accounts.
    Login(CheckLogin),
    /// The app's own login page and rule.
    Guard { login_url: String, allow: Guard },
}

/// Whoever is using the panel.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Person {
    pub name: String,
    /// May also change plugins; see [`Admin::full_rights`](crate::Admin::full_rights).
    pub full: bool,
}

pub(crate) struct Auth {
    access: Access,
    full_rights: Option<FullRights>,
    secret: String,
    /// With [`Access::Config`]: the name and the proof of name and password.
    account: Option<(String, Vec<u8>)>,
    failures: Mutex<HashMap<Option<IpAddr>, (u32, Instant)>>,
    /// To tell the developer when the server starts.
    pub note: Option<String>,
}

/// Kept in the session of someone who logged in.
#[derive(Serialize, Deserialize)]
struct Login {
    name: String,
    at: u64,
    /// Proof of the password they used, so changing it logs everyone out.
    proof: Vec<u8>,
}

impl Auth {
    pub fn new(
        access: Access,
        full_rights: Option<FullRights>,
        config: &Config,
        secret: String,
    ) -> Result<Self, String> {
        let mut auth = Self {
            access,
            full_rights,
            secret,
            account: None,
            failures: Mutex::default(),
            note: None,
        };
        if matches!(auth.access, Access::Config) {
            let name = setting(config, "ADMIN_USER").unwrap_or_else(|| "admin".to_string());
            let password = match setting(config, "ADMIN_PASSWORD") {
                Some(password) => password,
                None if config.debug() => {
                    // The same one as long as the secret key stays the same.
                    let password: String = auth.proof("debug", "password")[..6]
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect();
                    auth.note = Some(format!(
                        "admin login while DEBUG is on: {name} / {password} \
                         (choose your own with HIVE_ADMIN_PASSWORD)"
                    ));
                    password
                }
                None => {
                    return Err(
                        "the admin panel needs a password: set the environment variable \
                         HIVE_ADMIN_PASSWORD (and HIVE_ADMIN_USER, normally \"admin\"), or use \
                         `Admin::login_with` or `Admin::guard` for your own accounts"
                            .to_string(),
                    );
                }
            };
            let proof = auth.proof(&name, &password);
            auth.account = Some((name, proof));
        }
        Ok(auth)
    }

    fn mac(&self, name: &str, password: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.secret.as_bytes())
            .expect("HMAC takes keys of any length");
        // The length keeps "ab"+"c" and "a"+"bc" apart.
        mac.update(format!("hive-admin:{}:{name}{password}", name.len()).as_bytes());
        mac
    }

    /// Only the server can make or check this, so it is safe in a cookie visitors can read.
    fn proof(&self, name: &str, password: &str) -> Vec<u8> {
        self.mac(name, password).finalize().into_bytes().to_vec()
    }

    /// The name of whoever is logged in and may use the panel.
    pub async fn who(&self) -> Option<String> {
        if let Access::Guard { allow, .. } = &self.access {
            return allow().await;
        }
        let login: Login = session().get(SESSION_KEY)?;
        let age = now().checked_sub(login.at)?;
        let still_valid = match &self.account {
            Some((name, proof)) => *name == login.name && *proof == login.proof,
            None => true,
        };
        (still_valid && age < STAY_LOGGED_IN).then_some(login.name)
    }

    /// The person who is logged in, with what they may do.
    pub async fn person(&self) -> Option<Person> {
        let name = self.who().await?;
        // Asked every time, so taking rights away works at once.
        let full = match &self.full_rights {
            Some(has) => has(name.clone()).await,
            None => true,
        };
        Some(Person { name, full })
    }

    /// Whether the one account is in the configuration of the server.
    pub fn uses_config(&self) -> bool {
        self.account.is_some()
    }

    /// The app's own login page, if it has one.
    pub fn login_url(&self) -> Option<&str> {
        match &self.access {
            Access::Guard { login_url, .. } => Some(login_url),
            _ => None,
        }
    }

    /// Check a name and password and log in. Guessing is stopped after some tries.
    pub async fn log_in(&self, name: &str, password: &str) -> Result<bool, HttpError> {
        let from = request().remote_addr.map(network);
        self.count_try(from)?;
        let proof = match (&self.access, &self.account) {
            (Access::Login(check), _) => {
                let ok = check(name.to_string(), password.to_string()).await?;
                ok.then(Vec::new)
            }
            // `verify_slice` takes as long for a near miss as for a wild guess.
            (_, Some((_, proof))) => self
                .mac(name, password)
                .verify_slice(proof)
                .is_ok()
                .then(|| proof.clone()),
            _ => None,
        };
        let Some(proof) = proof else {
            tracing::warn!("failed admin login as {name:?} from {from:?}");
            return Ok(false);
        };
        self.failures().remove(&from);
        session().regenerate();
        session().set(
            SESSION_KEY,
            Login {
                name: name.to_string(),
                at: now(),
                proof,
            },
        )?;
        tracing::info!("admin login: {name}");
        Ok(true)
    }

    pub fn log_out(&self) {
        session().remove(SESSION_KEY);
        session().regenerate();
    }

    fn failures(&self) -> std::sync::MutexGuard<'_, HashMap<Option<IpAddr>, (u32, Instant)>> {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counted before the password is checked, so many tries at once don't slip through.
    fn count_try(&self, from: Option<IpAddr>) -> Result<(), HttpError> {
        let mut failures = self.failures();
        failures.retain(|_, (_, since)| since.elapsed() < FAILURE_WINDOW);
        let (count, _) = failures.entry(from).or_insert((0, Instant::now()));
        if *count >= MAX_FAILURES {
            return Err(abort(
                429,
                "Too many wrong passwords. Try again in 15 minutes.",
            ));
        }
        *count += 1;
        Ok(())
    }
}

/// A setting as text. The configuration reads `12345` from the environment as a number.
fn setting(config: &Config, key: &str) -> Option<String> {
    let text = match config.get(key)? {
        serde_json::Value::String(s) => s.clone(),
        other => std::env::var(format!("HIVE_{key}")).unwrap_or_else(|_| other.to_string()),
    };
    Some(text).filter(|t| !t.is_empty())
}

/// One visitor can have a whole IPv6 /64 network to pick addresses from.
fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & (u128::MAX << 64)).into()),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
