use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use bytes::Bytes;
use hive_core::{HttpError, Method, request};
use hive_session::session;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::outside::Outside;
use crate::panel::{Panel, query};
use crate::plugin::{Health, Need, Plugin, PluginInfo, Setting, Settings, Wrong};
use crate::plugin_store::{PluginData, SignedIn};
use crate::registry::{BuiltIn, Registry};
use crate::time;

const SESSION_KEY: &str = "_admin_sign_in";
/// How long someone may take at the other side.
const PATIENCE: u64 = 10 * 60;
/// How long the other side may take to answer the server.
const LIMIT: Duration = Duration::from_secs(15);
/// Clocks are never exactly the same.
const CLOCKS: u64 = 120;

/// Log in to the panel with an account of Google or Microsoft, next to the name and password.
///
/// People with full rights fill in who may come in: addresses, or everyone of a domain. The first
/// time someone logs in, their address is tied to the permanent id of that account, because an
/// address can go to another person later. To let another account use the address, take it off the
/// list, save, and add it again. Whoever is taken off the list is out at once.
///
/// It needs the session cookie to be `SameSite=Lax`, which it is unless you change it, and it does
/// nothing in an app with its own login page ([`Admin::guard`](crate::Admin::guard)).
#[derive(Default)]
pub struct SignIn {
    pub(crate) door: Arc<Door>,
}

impl SignIn {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Default)]
pub(crate) struct Door {
    pub outside: Outside,
    /// What is wrong with the settings, according to the other side.
    problem: Mutex<Option<String>>,
    /// In place of the server of Google or Microsoft that gives the tokens.
    #[cfg(test)]
    pub instead: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Way {
    Google,
    Microsoft,
}

/// A button on the login page.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct WayView {
    pub key: &'static str,
    pub label: String,
    pub url: String,
}

/// Kept in the session while someone is at the other side.
#[derive(Serialize, Deserialize)]
struct Going {
    way: Way,
    at: u64,
    state: String,
    nonce: String,
    verifier: String,
    next: String,
}

/// Who the other side says it is.
#[derive(Debug, PartialEq)]
struct Identity {
    address: String,
    account: SignedIn,
}

impl Way {
    const ALL: [Self; 2] = [Self::Google, Self::Microsoft];

    pub fn find(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|way| way.key() == key)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Microsoft => "microsoft",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Microsoft => "Microsoft",
        }
    }

    fn setting(self, settings: &Settings, what: &str) -> String {
        settings.get(&format!("{}-{what}", self.key())).to_string()
    }

    /// Whether someone filled it in.
    fn is_set(self, settings: &Settings) -> bool {
        !self.setting(settings, "id").is_empty()
    }

    fn authorize(self, settings: &Settings) -> String {
        match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            Self::Microsoft => format!("{}/oauth2/v2.0/authorize", microsoft(settings)),
        }
    }

    fn token(self, settings: &Settings) -> String {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token".to_string(),
            Self::Microsoft => format!("{}/oauth2/v2.0/token", microsoft(settings)),
        }
    }

    /// Where the other side sends people back to.
    fn back(self, settings: &Settings, panel: &str) -> String {
        format!("{}{panel}/login/{}/back", site(settings), self.key())
    }
}

fn microsoft(settings: &Settings) -> String {
    let tenant = settings.get("microsoft-tenant").to_lowercase();
    format!("https://login.microsoftonline.com/{tenant}")
}

fn site(settings: &Settings) -> &str {
    settings.get("site").trim_end_matches('/')
}

impl Plugin for SignIn {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("sign-in", "Login with Google or Microsoft")
            .about("People log in here with the account they have already. The password stays too.")
            .group("Panel")
            .icon("key")
            .setting(
                Setting::text("site", "Address of this site")
                    .required()
                    .help("Such as https://example.com."),
            )
            .setting(
                Setting::long("people", "Who may log in")
                    .required()
                    .help("An email address per line, or @example.com for everyone of that company."),
            )
            .setting(Setting::long("full", "Who of them may also change plugins").help(
                "Written in the same way. They can also change this list. The app itself can have \
                 other rules for this.",
            ))
            .setting(Setting::text("google-id", "Google: client ID").help(
                "Made at console.cloud.google.com, as a web application. Its redirect address is \
                 the address of this site, and then {panel}/login/google/back",
            ))
            .setting(Setting::secret("google-secret", "Google: client secret"))
            .setting(
                Setting::text("microsoft-tenant", "Microsoft: directory (tenant) ID").help(
                    "Made at entra.microsoft.com, under App registrations. Its redirect address \
                     (Web) is the address of this site, and then {panel}/login/microsoft/back",
                ),
            )
            .setting(Setting::text(
                "microsoft-id",
                "Microsoft: application (client) ID",
            ))
            .setting(Setting::secret(
                "microsoft-secret",
                "Microsoft: client secret",
            ))
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::Other("Google or Microsoft see who logs in, and when.".to_string()),
            Need::Other("People on the list can change what is in this panel.".to_string()),
        ]
    }

    fn missing(&self) -> Option<String> {
        self.door.outside.missing()
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        if !is_site(site(settings)) {
            let text = "Only https:// and the name of the site, without a page.";
            return Err(Wrong::at("site", text));
        }
        for key in ["people", "full"] {
            let wrong = lines(settings.get(key)).find(|line| !is_address(line));
            if let Some(line) = wrong {
                let text = format!("“{line}” is not an email address, and not like @example.com.");
                return Err(Wrong::at(key, text));
            }
        }
        for way in Way::ALL {
            let has = |what: &str| !way.setting(settings, what).is_empty();
            if way.is_set(settings) && !has("secret") {
                let key = format!("{}-secret", way.key());
                return Err(Wrong::at(key, "Fill this in too."));
            }
            if has("secret") && !way.is_set(settings) {
                let key = format!("{}-id", way.key());
                return Err(Wrong::at(key, "Fill this in too."));
            }
        }
        // With a name like `common` everyone with an account could come from anywhere.
        let tenant = settings.get("microsoft-tenant");
        if Way::Microsoft.is_set(settings) && uuid::Uuid::try_parse(tenant).is_err() {
            let text = "This is a long id, such as 1b2c3d4e-0000-4000-8000-1234567890ab.";
            return Err(Wrong::at("microsoft-tenant", text));
        }
        if !Way::ALL.iter().any(|way| way.is_set(settings)) {
            return Err(
                "Fill in the ID and the secret of Google, of Microsoft, or of both.".into(),
            );
        }
        Ok(())
    }

    fn health(&self, _settings: &Settings) -> Health {
        let problem = self.door.problem();
        problem.clone().map_or(Health::Ok, Health::Warning)
    }
}

impl Door {
    fn problem(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.problem.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn lines(list: &str) -> impl Iterator<Item = String> {
    let lines = list.lines().map(|line| line.trim().to_lowercase());
    lines.filter(|line| !line.is_empty())
}

/// `ada@example.com` or `@example.com`
fn is_address(line: &str) -> bool {
    let fits = |c: char| !c.is_whitespace() && !"@,;<>\"".contains(c);
    line.split_once('@').is_some_and(|(name, domain)| {
        name.chars().all(fits) && domain.chars().all(fits) && domain.contains('.')
    })
}

/// `https://example.com`, or this computer itself, to try it out.
fn is_site(site: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || "-.:[]".contains(c);
    let is_host = |host: &str| !host.is_empty() && host.chars().all(fits);
    if let Some(host) = site.strip_prefix("https://") {
        return is_host(host);
    }
    site.strip_prefix("http://").is_some_and(|host| {
        let name = host.split(':').next().unwrap_or_default();
        is_host(host) && ["localhost", "127.0.0.1"].contains(&name)
    })
}

/// Whether someone is on a list. Everyone of a domain only counts if the other side says that the
/// account belongs to it: anyone can make a private account with a company address they once had.
fn is_on(list: &str, address: &str, account: &SignedIn) -> bool {
    lines(list).any(|line| match line.strip_prefix('@') {
        Some(domain) => {
            account.domain.as_deref() == Some(domain) && address.ends_with(line.as_str())
        }
        None => line == address,
    })
}

/// Of the accounts that are known, by way and address.
fn account_key(way: Way, address: &str) -> String {
    format!("{} {address}", way.key())
}

/// The settings, if it is on.
fn active(plugins: &Registry) -> Option<(Arc<Door>, Arc<Settings>)> {
    let active = plugins.active();
    active
        .iter()
        .find_map(|plugin| match &plugin.entry.built_in {
            BuiltIn::SignIn(door) => Some((Arc::clone(door), Arc::clone(&plugin.settings))),
            _ => None,
        })
}

/// Whether someone who logged in this way may still be here, and whether they have full rights.
/// Asked every time, so a change to the list works at once.
pub(crate) fn may_stay(plugins: &Registry, way: &str, address: &str) -> Option<bool> {
    let way = Way::find(way)?;
    let (_, settings) = active(plugins)?;
    let data = plugins.data();
    let account = data.signed_in.get(&account_key(way, address))?;
    let stays = way.is_set(&settings) && is_on(settings.get("people"), address, account);
    stays.then(|| is_on(settings.get("full"), address, account))
}

/// Forget the accounts of who is not on the list any more, after someone changed it.
pub(crate) fn tidy(data: &mut PluginData, settings: &Settings) {
    data.signed_in.retain(|key, account| {
        let address = key.split_once(' ').map_or("", |(_, address)| address);
        is_on(settings.get("people"), address, account)
    });
}

/// The buttons for the login page.
pub(crate) fn ways(panel: &Panel) -> Vec<WayView> {
    if panel.auth.login_url().is_some() {
        return Vec::new();
    }
    let Some((_, settings)) = active(&panel.plugins) else {
        return Vec::new();
    };
    let ways = Way::ALL.into_iter().filter(|way| way.is_set(&settings));
    let view = |way: Way| WayView {
        key: way.key(),
        label: format!("Sign in with {}", way.name()),
        url: format!("{}/login/{}", panel.url, way.key()),
    };
    ways.map(view).collect()
}

fn random() -> String {
    // 244 random bits, from the system.
    let parts = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];
    parts.map(|part| part.simple().to_string()).concat()
}

fn find(panel: &Panel, key: &str) -> Option<(Way, Arc<Door>, Arc<Settings>)> {
    let way = Way::find(key).filter(|_| panel.auth.login_url().is_none())?;
    let (door, settings) = active(&panel.plugins)?;
    way.is_set(&settings).then_some((way, door, settings))
}

/// Someone pressed the button: where to send them.
pub(crate) fn leave(panel: &Panel, key: &str) -> Result<String, HttpError> {
    let (way, _, settings) = find(panel, key).ok_or_else(|| HttpError::not_found("Not Found"))?;
    let next = request().arg("next").filter(|next| panel.is_inside(next));
    let going = Going {
        way,
        at: time::now(),
        state: random(),
        nonce: random(),
        verifier: random(),
        next: next.unwrap_or_else(|| format!("{}/", panel.url)),
    };
    let challenge = BASE64.encode(Sha256::digest(&going.verifier));
    let to = query(&[
        ("client_id", &way.setting(&settings, "id")),
        ("response_type", "code"),
        ("response_mode", "query"),
        ("scope", "openid email profile"),
        ("redirect_uri", &way.back(&settings, &panel.url)),
        ("state", &going.state),
        ("nonce", &going.nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("prompt", "select_account"),
    ]);
    session().set(SESSION_KEY, going)?;
    Ok(format!("{}?{to}", way.authorize(&settings)))
}

/// Someone comes back. Gives the page they wanted, or what to tell them.
pub(crate) async fn come_back(panel: &Panel, key: &str) -> Result<String, HttpError> {
    let (way, door, settings) =
        find(panel, key).ok_or_else(|| HttpError::not_found("Not Found"))?;
    let name = way.name();
    let refuse = |text: String| Err(HttpError::new(hive_core::StatusCode::FORBIDDEN, text));
    let going: Option<Going> = session().get(SESSION_KEY);
    session().remove(SESSION_KEY);
    let state = request().arg("state").unwrap_or_default();
    let going = going.filter(|going| {
        going.way == way && going.state == state && time::now() < going.at + PATIENCE
    });
    let Some(going) = going else {
        return refuse(format!("Logging in with {name} took too long. Try again."));
    };
    if let Some(error) = request().arg("error") {
        tracing::warn!("admin login with {name}: {error:?}");
        return refuse(match error.as_str() {
            "access_denied" => format!("You stopped logging in with {name}."),
            _ => format!("{name} could not log you in. Try again."),
        });
    }
    let code = request().arg("code").unwrap_or_default();

    let from = panel.auth.count_try()?;
    let back = way.back(&settings, &panel.url);
    let claims = match door
        .claims(way, &settings, &code, &going.verifier, &back)
        .await
    {
        Ok(claims) => claims,
        Err(why) => {
            tracing::error!("admin login with {name}: {why}");
            return refuse(format!(
                "Logging in with {name} doesn't work now. Try again, or use your password."
            ));
        }
    };
    let who = match identity(way, &settings, &claims, &going.nonce, time::now()) {
        Ok(who) => who,
        Err(why) => {
            tracing::warn!("admin login with {name}: {why}");
            return refuse(format!("{name} could not log you in. Try again."));
        }
    };

    let address = who.address;
    if !is_on(settings.get("people"), &address, &who.account) {
        tracing::warn!("admin login with {name}: {address:?} is not on the list");
        return refuse(format!(
            "{address} may not come in here. Ask someone who can change the plugins to add you."
        ));
    }
    let key = account_key(way, &address);
    if !panel.plugins.remember(&key, &who.account).await? {
        tracing::warn!("admin login with {name}: another account now has {address:?}");
        return refuse(format!(
            "{address} was another {name} account before. Ask someone who can change the plugins \
             to take it off the list, save, and add it again."
        ));
    }
    panel.auth.let_in(&address, way.key(), from)?;
    Ok(going.next)
}

impl Door {
    /// Swap the code for what the other side says about this person.
    ///
    /// The answer comes straight from Google or Microsoft over a safe connection, so its signature
    /// needs no check (OpenID Connect Core 3.1.3.7, point 6).
    async fn claims(
        &self,
        way: Way,
        settings: &Settings,
        code: &str,
        verifier: &str,
        back: &str,
    ) -> Result<Value, String> {
        let address = way.token(settings);
        #[cfg(test)]
        let address = self.instead.clone().unwrap_or(address);
        let to = self.outside.address(&address)?;
        let body = query(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", back),
            ("client_id", &way.setting(settings, "id")),
            ("client_secret", &way.setting(settings, "secret")),
            ("code_verifier", verifier),
        ]);
        let headers = [
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("accept", "application/json".to_string()),
        ];
        let sending = self
            .outside
            .send(Method::POST, &to, &headers, Bytes::from(body), 256 * 1024);
        let answer = tokio::time::timeout(LIMIT, sending).await;
        let answer = answer
            .map_err(|_| "no answer in time".to_string())?
            .map_err(|problem| problem.text)?;
        let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
        let text = |key: &str| body[key].as_str().unwrap_or_default();
        if answer.status != 200 {
            let (error, name) = (text("error"), way.name());
            // An old or used code is a matter of trying again; the rest is about the settings.
            if [
                "invalid_client",
                "unauthorized_client",
                "redirect_uri_mismatch",
            ]
            .contains(&error)
            {
                let why = format!("{name} doesn't accept the settings: {error}.");
                *self.problem() = Some(why);
            }
            let status = answer.status;
            return Err(format!("{status} {error}: {}", text("error_description")));
        }
        *self.problem() = None;
        let payload = text("id_token").split('.').nth(1).unwrap_or_default();
        let payload = BASE64.decode(payload.trim_end_matches('='));
        let payload = payload.map_err(|_| "the id token can't be read".to_string())?;
        serde_json::from_slice(&payload).map_err(|_| "the id token can't be read".to_string())
    }
}

/// Check that a token is for us, for this attempt and still good, and read who it is.
fn identity(
    way: Way,
    settings: &Settings,
    claims: &Value,
    nonce: &str,
    now: u64,
) -> Result<Identity, String> {
    let text = |key: &str| claims[key].as_str().unwrap_or_default();
    let id = way.setting(settings, "id");
    // More than one receiver is allowed by the standard, but neither of these two does that.
    if text("aud") != id {
        return Err("the token is for another app".to_string());
    }
    if text("nonce") != nonce {
        return Err("the token is from another attempt".to_string());
    }
    if claims["exp"].as_u64().is_none_or(|end| end + CLOCKS < now) {
        return Err("the token is too old".to_string());
    }
    let (address, account) = match way {
        Way::Google => {
            if !["https://accounts.google.com", "accounts.google.com"].contains(&text("iss")) {
                return Err("the token is not from Google".to_string());
            }
            if claims["email_verified"] != Value::Bool(true) {
                return Err("the email address is not confirmed".to_string());
            }
            let account = SignedIn {
                id: text("sub").to_string(),
                domain: claims["hd"].as_str().map(str::to_lowercase),
            };
            (text("email").to_lowercase(), account)
        }
        Way::Microsoft => {
            let tenant = settings.get("microsoft-tenant").to_lowercase();
            let issuer = format!("https://login.microsoftonline.com/{tenant}/v2.0");
            if text("tid") != tenant || text("iss") != issuer {
                return Err("the token is from another organization".to_string());
            }
            // Whoever manages the organization decides about these names.
            let address = text("preferred_username").to_lowercase();
            let domain = address
                .split_once('@')
                .map(|(_, domain)| domain.to_string());
            let id = text("oid").to_string();
            (address, SignedIn { id, domain })
        }
    };
    if account.id.is_empty() || !is_address(&address) || address.starts_with('@') {
        return Err("the token does not say who it is".to_string());
    }
    Ok(Identity { address, account })
}

#[cfg(test)]
#[path = "sign_in_tests.rs"]
mod tests;
