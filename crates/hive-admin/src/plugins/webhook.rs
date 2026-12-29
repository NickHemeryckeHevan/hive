use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use hive_core::http::Uri;
use hive_core::{HttpError, Method};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::sync::Semaphore;

use crate::outside::{Outside, Problem};
use crate::plugin::{
    Ctx, Found, Health, Job, Need, Plugin, PluginInfo, Screen, Setting, Settings, Wrong, hears,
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
    outside: Outside,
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
            outside: Outside::new(),
            pauses: PAUSES,
            room: Semaphore::new(AT_ONCE),
            sent: Mutex::default(),
            waiting: Mutex::default(),
        }
    }

    async fn try_once(
        &self,
        to: &Uri,
        headers: &[(&str, String)],
        body: Bytes,
    ) -> Result<u16, Problem> {
        let mut all = vec![
            ("content-type", "application/json".to_string()),
            ("user-agent", "hive-webhook".to_string()),
        ];
        all.extend_from_slice(headers);
        let sent = self.outside.send(Method::POST, to, &all, body, 0);
        let answer = tokio::time::timeout(TIMEOUT, sent)
            .await
            .map_err(|_| Problem::new("no answer in time", true))??;
        match answer.status {
            status @ 200..=299 => Ok(status),
            status @ 300..=399 => Err(Problem::new(
                format!("{status}: it redirects; fill in the final address"),
                false,
            )),
            status @ (408 | 429 | 500..) => Err(Problem::new(status.to_string(), true)),
            status => Err(Problem::new(status.to_string(), false)),
        }
    }

    fn waiting(&self) -> MutexGuard<'_, VecDeque<Delivery>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Send it, and note how that went. `Err` says whether another try can help.
    async fn deliver(&self, settings: &Settings, one: &Delivery) -> Result<u16, Problem> {
        let to = self
            .outside
            .address(settings.get("url"))
            .map_err(Problem::never)?;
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
        self.outside.missing()
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let read = self.outside.address(settings.get("url"));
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
        let host = self
            .outside
            .address(settings.get("url"))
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

/// Whether someone wants this event: `order.created, stock.*`, or nothing for all of them.
fn wants(events: &str, name: &str) -> bool {
    let mut all = events.split(',').map(str::trim).filter(|e| !e.is_empty());
    events.trim().is_empty() || all.any(|event| hears(event, name))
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

#[cfg(test)]
#[path = "webhook_tests.rs"]
mod tests;
