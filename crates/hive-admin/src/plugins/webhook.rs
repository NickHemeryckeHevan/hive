use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hive_core::http::{Request, Uri, uri::Scheme};
use hive_core::{HttpError, header};
use hmac::{Hmac, Mac};
use http_body_util::Full;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_rustls::TlsConnector;

use crate::plugin::{
    Ctx, Found, Health, Job, Need, Plugin, PluginInfo, Screen, Setting, Settings, Wrong,
};
use crate::time;

const TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait before the second and third try.
const PAUSES: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(10)];
const AT_ONCE: usize = 8;
const REMEMBERED: usize = 50;
const SEND_AGAIN_EVERY: Duration = Duration::from_secs(5 * 60);
/// What still can't be delivered after this is given up.
const KEEP_TRYING: u64 = 24 * 3600;
const MOST_WAITING: usize = 200;
/// Failures in a row before the store warns.
const FAILS_OFTEN: usize = 3;

/// Posts the events of the app as JSON to an address outside, signed so the receiver can see that
/// they are real. Only to https addresses on the public internet; it follows no redirects.
///
/// What doesn't arrive is sent again every five minutes for a day. That list is in memory: a
/// restart of the server empties it.
///
/// The body is `{"id", "event", "at", "data"}`. `Hive-Signature` is `sha256=` and the hexadecimal
/// HMAC-SHA256, with the secret as key, of `Hive-Timestamp`, a dot and the body.
pub struct Webhook {
    tls: OnceLock<Result<TlsConnector, String>>,
    /// Off only in tests, which have a server of their own.
    only_public: bool,
    pauses: [Duration; 2],
    room: Semaphore,
    sent: Mutex<VecDeque<Sent>>,
    /// To send again later, the oldest first.
    waiting: Mutex<VecDeque<Delivery>>,
}

/// An event on its way.
#[derive(Clone)]
struct Delivery {
    id: String,
    event: String,
    at: u64,
    body: Bytes,
}

/// A delivery, for the screen.
struct Sent {
    at: u64,
    event: String,
    result: String,
    arrived: bool,
}

/// Why it did not arrive, and whether another try can help.
struct Problem {
    text: String,
    again: bool,
}

impl Problem {
    fn new(text: impl Into<String>, again: bool) -> Self {
        Self {
            text: text.into(),
            again,
        }
    }
}

impl Problem {
    fn never(text: String) -> Self {
        Self::new(text, false)
    }
}

impl Delivery {
    fn new(event: &str, data: &Value) -> Self {
        let (id, at) = (uuid::Uuid::new_v4().to_string(), time::now());
        let body = json!({ "id": id, "event": event, "at": at, "data": data });
        Self {
            id,
            event: event.to_string(),
            at,
            body: Bytes::from(body.to_string()),
        }
    }

    /// Whether this email address is somewhere in it, as a value of its own.
    fn is_about(&self, email: &str) -> bool {
        fn has(value: &Value, email: &str) -> bool {
            match value {
                Value::String(text) => text.trim().eq_ignore_ascii_case(email),
                Value::Array(all) => all.iter().any(|v| has(v, email)),
                Value::Object(all) => all.values().any(|v| has(v, email)),
                _ => false,
            }
        }
        serde_json::from_slice(&self.body).is_ok_and(|body| has(&body, email))
    }
}

impl Default for Webhook {
    fn default() -> Self {
        Self::new()
    }
}

impl Webhook {
    pub fn new() -> Self {
        Self {
            tls: OnceLock::new(),
            only_public: true,
            pauses: PAUSES,
            room: Semaphore::new(AT_ONCE),
            sent: Mutex::default(),
            waiting: Mutex::default(),
        }
    }

    fn tls(&self) -> Result<&TlsConnector, String> {
        let made = self.tls.get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            match roots.is_empty() {
                true => Err("The server has no certificates: install `ca-certificates`.".into()),
                false => connector(roots),
            }
        });
        made.as_ref().map_err(Clone::clone)
    }

    /// One try. The answer is only read as far as its status.
    async fn post(
        &self,
        to: &Uri,
        headers: &[(&str, String)],
        body: Bytes,
    ) -> Result<u16, Problem> {
        let host = host_of(to).ok_or_else(|| Problem::new("the address has no host", false))?;
        let port = to.port_u16().unwrap_or(443);
        let tls = self.tls().map_err(|e| Problem::new(e, false))?;

        // Looked up once and then used, so the name can't point elsewhere a moment later.
        let found = tokio::net::lookup_host((host, port)).await;
        let addresses: Vec<SocketAddr> = found
            .map_err(|_| Problem::new("the address was not found", true))?
            .collect();
        if self.only_public && addresses.iter().any(|a| !is_public(a.ip())) {
            return Err(Problem::new(
                "the address is inside a private network",
                false,
            ));
        }
        let connect = TcpStream::connect(addresses.as_slice()).await;
        let stream = connect.map_err(|_| Problem::new("no connection", true))?;
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| Problem::new("the address has no valid host", false))?;
        let stream = tls
            .connect(name, stream)
            .await
            .map_err(|_| Problem::new("no safe connection (certificate)", true))?;
        let broke = |_| Problem::new("the connection broke", true);
        let (mut client, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(broke)?;

        let path = to.path_and_query().map_or("/", |p| p.as_str());
        let host = to.authority().map_or(host, |a| a.as_str());
        let mut request = Request::post(path)
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::USER_AGENT, "hive-webhook");
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let request = request
            .body(Full::new(body))
            .map_err(|_| Problem::new("the event can't be sent", false))?;
        let answer = client.send_request(request);
        tokio::pin!(answer);
        tokio::pin!(connection);
        // Both at once, in this task: the connection does the work, and ends with it.
        let answer = tokio::select! {
            answer = &mut answer => answer,
            _ = &mut connection => answer.await,
        };
        Ok(answer.map_err(broke)?.status().as_u16())
    }

    async fn try_once(
        &self,
        to: &Uri,
        headers: &[(&str, String)],
        body: Bytes,
    ) -> Result<u16, Problem> {
        let status = tokio::time::timeout(TIMEOUT, self.post(to, headers, body))
            .await
            .map_err(|_| Problem::new("no answer in time", true))??;
        match status {
            200..=299 => Ok(status),
            300..=399 => Err(Problem::new(
                format!("{status}: it redirects; fill in the final address"),
                false,
            )),
            408 | 429 | 500.. => Err(Problem::new(status.to_string(), true)),
            _ => Err(Problem::new(status.to_string(), false)),
        }
    }

    fn waiting(&self) -> MutexGuard<'_, VecDeque<Delivery>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Send it, and note how that went. `Err` says whether another try can help.
    async fn deliver(&self, settings: &Settings, one: &Delivery) -> Result<u16, Problem> {
        let to = address(settings.get("url"), self.only_public).map_err(Problem::never)?;
        let text = String::from_utf8_lossy(&one.body);
        let headers = [
            ("hive-event", one.event.clone()),
            ("hive-delivery", one.id.clone()),
            ("hive-timestamp", one.at.to_string()),
            (
                "hive-signature",
                signature(settings.get("secret"), one.at, &text),
            ),
        ];
        let mut pauses = self.pauses.iter();
        loop {
            let tried = {
                let room = self.room.acquire().await;
                let _room = room.map_err(|_| Problem::new("the server stops", true))?;
                self.try_once(&to, &headers, one.body.clone()).await
            };
            match (tried, pauses.next()) {
                (Err(problem), Some(pause)) if problem.again => tokio::time::sleep(*pause).await,
                (Err(problem), _) => {
                    self.remember(&one.event, format!("Failed: {}", problem.text), false);
                    // Only the host: there can be a key in the rest of the address.
                    let host = to.host().unwrap_or_default();
                    let text = format!("not delivered to {host}: {}", problem.text);
                    return Err(Problem::new(text, problem.again));
                }
                (Ok(status), _) => {
                    self.remember(&one.event, format!("Arrived ({status})"), true);
                    return Ok(status);
                }
            }
        }
    }

    /// Send an event; what can still arrive later waits for the job.
    async fn send(&self, settings: &Settings, name: &str, data: &Value) -> Result<(), String> {
        if !wants(settings.get("events"), name) {
            return Ok(());
        }
        let one = Delivery::new(name, data);
        match self.deliver(settings, &one).await {
            Ok(_) => Ok(()),
            Err(problem) => {
                if problem.again {
                    let mut waiting = self.waiting();
                    waiting.push_back(one);
                    while waiting.len() > MOST_WAITING {
                        waiting.pop_front();
                    }
                }
                Err(problem.text)
            }
        }
    }

    async fn send_again(&self, settings: &Settings) -> Result<String, String> {
        let start = self.waiting().len();
        if start == 0 {
            return Ok("Nothing to send again.".to_string());
        }
        let mut arrived = 0;
        for _ in 0..start {
            // It stays in the list until it arrived, in case this is stopped halfway.
            let Some(one) = self.waiting().front().cloned() else {
                break;
            };
            let sent = self.deliver(settings, &one).await;
            let too_old = time::now().saturating_sub(one.at) > KEEP_TRYING;
            if let Err(problem) = &sent
                && problem.again
                && !too_old
            {
                // The others go to the same place: try again next time.
                return Err(format!("{arrived} arrived; {}", problem.text));
            }
            self.waiting().retain(|other| other.id != one.id);
            arrived += usize::from(sent.is_ok());
        }
        Ok(format!("{arrived} of {start} arrived."))
    }

    fn remember(&self, event: &str, result: String, arrived: bool) {
        let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        sent.push_front(Sent {
            at: time::now(),
            event: event.to_string(),
            result,
            arrived,
        });
        sent.truncate(REMEMBERED);
    }
}

impl Plugin for Webhook {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("webhook", "Webhook")
            .about("Tells another system when something happens here.")
            .group("Connections")
            .icon("send")
            .setting(
                Setting::text("url", "Address")
                    .required()
                    .help("Starts with https:// and is on the public internet."),
            )
            .setting(
                Setting::secret("secret", "Secret")
                    .required()
                    .help("The other side uses the same one to check the signature."),
            )
            .setting(Setting::text("events", "Only these events").help(
                "Separated by commas, such as order.created, or order.* for all about orders. \
                 Empty: everything.",
            ))
            .screen("Deliveries")
            .try_out()
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::SendsTo("the address you fill in".to_string()),
            // Events can be about people, and those that wait are kept.
            Need::ReadsPeople,
        ]
    }

    fn missing(&self) -> Option<String> {
        self.tls().err()
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let read = address(settings.get("url"), self.only_public);
        read.map(drop).map_err(|problem| Wrong::at("url", problem))
    }

    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        let test = Delivery::new("test", &json!({ "message": "This is a test." }));
        let sent = tokio::time::timeout(TIMEOUT, self.deliver(ctx, &test)).await;
        match sent {
            Ok(Ok(status)) => Ok(format!("The event “test” arrived ({status}).")),
            Ok(Err(problem)) => Err(HttpError::internal(problem.text)),
            Err(_) => Err(HttpError::internal("no answer in time")),
        }
    }

    async fn on_event(&self, ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        self.send(ctx, name, data)
            .await
            .map_err(HttpError::internal)
    }

    fn jobs(&self) -> Vec<Job> {
        let again = Job::every(SEND_AGAIN_EVERY, "again", "Send again what did not arrive");
        vec![again.limit(SEND_AGAIN_EVERY)]
    }

    async fn run_job(&self, ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        self.send_again(ctx).await.map_err(HttpError::internal)
    }

    fn health(&self, _settings: &Settings) -> Health {
        let waiting = self.waiting().len();
        let sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        let failed = sent.iter().take_while(|s| !s.arrived).count();
        match (waiting, failed) {
            (0, 0..FAILS_OFTEN) => Health::Ok,
            (0, _) => Health::Warning(format!("The last {failed} events did not arrive.")),
            (1, _) => Health::Warning("1 event waits to be sent again.".to_string()),
            (n, _) => Health::Warning(format!("{n} events wait to be sent again.")),
        }
    }

    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let waiting = self.waiting();
        let about = waiting.iter().filter(|one| one.is_about(email));
        about
            .map(|one| {
                Ok(Found::new(
                    "Event to send again",
                    serde_json::from_slice(&one.body)?,
                ))
            })
            .collect()
    }

    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        let mut waiting = self.waiting();
        let before = waiting.len();
        waiting.retain(|one| !one.is_about(email));
        Ok(before - waiting.len())
    }

    async fn screen(&self, settings: &Ctx) -> Result<Screen, HttpError> {
        let host = address(settings.get("url"), self.only_public)
            .ok()
            .and_then(|to| to.host().map(str::to_string))
            .unwrap_or_default();
        let sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = sent
            .iter()
            .map(|s| vec![time::show(s.at), s.event.clone(), s.result.clone()])
            .collect();
        Ok(Screen::new()
            .text(format!(
                "The last {REMEMBERED} events sent to {host} since the server started."
            ))
            .table(["When", "Event", "Result"], rows, "Nothing sent yet."))
    }
}

/// The same as `hive-db` uses, so the app has one.
#[allow(deprecated)] // only because it has no post-quantum key exchange
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn connector(roots: RootCertStore) -> Result<TlsConnector, String> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// `sha256=` and the HMAC of the time and the body. The time is in it so nobody can send an old
/// event again without that being seen.
fn signature(secret: &str, at: u64, body: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(format!("{at}.{body}").as_bytes());
    let bytes = mac.finalize().into_bytes();
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256={hex}")
}

/// `order.created, stock.*`
fn wants(events: &str, name: &str) -> bool {
    let mut all = events.split(',').map(str::trim).filter(|e| !e.is_empty());
    events.trim().is_empty()
        || all.any(|event| match event.strip_suffix('*') {
            Some(start) => name.starts_with(start),
            None => name == event,
        })
}

/// The host without the brackets of an IPv6 address.
fn host_of(uri: &Uri) -> Option<&str> {
    let host = uri.host()?;
    let inside = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    Some(inside.unwrap_or(host))
}

/// Read an address people typed. A name is only looked up when something is sent.
fn address(text: &str, only_public: bool) -> Result<Uri, String> {
    let uri: Uri = text
        .parse()
        .map_err(|_| "This is not an address.".to_string())?;
    if uri.scheme() != Some(&Scheme::HTTPS) {
        return Err("The address must start with https://.".to_string());
    }
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err("Leave the name and password out of the address.".to_string());
    }
    let host = host_of(&uri).unwrap_or_default();
    let is_private = match host.parse::<IpAddr>() {
        Ok(ip) => !is_public(ip),
        Err(_) => host.eq_ignore_ascii_case("localhost") || host.is_empty(),
    };
    if only_public && is_private {
        return Err("This address is inside a private network.".to_string());
    }
    Ok(uri)
}

/// Whether an address is on the public internet. Everything that is not clearly so is refused:
/// this server must not be used to reach machines behind it.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = match a {
        0 | 10 | 127 | 224.. => true,
        100 => (64..128).contains(&b), // shared by providers, also used by VPNs
        169 => b == 254,               // also where clouds keep their keys
        172 => (16..32).contains(&b),
        192 => b == 168 || (b == 0 && (c == 0 || c == 2)) || (b == 88 && c == 99),
        198 => b == 18 || b == 19 || (b == 51 && c == 100),
        203 => b == 0 && c == 113,
        _ => false,
    };
    !special
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    match ip.segments() {
        // Another way to write an IPv4 address (NAT64, 6to4).
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] | [0x2002, high, low, ..] => {
            is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)))
        }
        [0x2001, 0..=0x1ff, ..] | [0x2001, 0xdb8, ..] | [0x3fff, 0..=0xfff, ..] => false,
        [first, ..] => (0x2000..0x4000).contains(&first),
    }
}

#[cfg(test)]
#[path = "webhook_tests.rs"]
mod tests;
