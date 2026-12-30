//! Sending mail, by the mail server that people fill in.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hive_admin::{Ctx, Health, Need, Plugin, PluginInfo, Setting, Settings, Wrong, admin};
use hive_core::{BoxFuture, HttpError, abort};
use lettre::message::{Mailbox, MultiPart, header::HeaderName, header::HeaderValue};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde_json::Value;

use crate::util::is_email;

const KEY: &str = "mail";
/// How long the mail server may take.
const LIMIT: Duration = Duration::from_secs(30);

type Sender =
    Arc<dyn Fn(String, Vec<u8>) -> BoxFuture<'static, Result<(), String>> + Send + Sync + 'static>;

/// Sends mail by a mail server (SMTP) that people fill in, for the newsletter and for your own app.
///
/// ```ignore
/// let mail = Mail::new();
/// let admin = Admin::new().plugin(mail.clone());
/// App::new().state(mail).with(admin);
/// // and in a handler:
/// state::<Mail>().send(Letter::new("ada@example.com", "Your order").text("It is on its way.")).await?;
/// ```
///
/// A copy of it is the same one.
#[derive(Clone, Default)]
pub struct Mail {
    /// Why the last one was not sent, if so.
    failed: Arc<Mutex<Option<String>>>,
    instead: Option<Sender>,
}

/// One mail to one person.
#[derive(Debug, Clone, PartialEq)]
pub struct Letter {
    to: String,
    subject: String,
    text: String,
    html: Option<String>,
    headers: Vec<(&'static str, String)>,
}

/// Why a mail was not sent.
#[derive(Debug, Clone, PartialEq)]
pub struct NotSent {
    pub why: String,
    /// Whether it can work later.
    pub again: bool,
}

impl NotSent {
    fn never(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            again: false,
        }
    }
}

impl From<NotSent> for HttpError {
    fn from(not: NotSent) -> Self {
        abort(502, format!("The mail was not sent: {}.", not.why))
    }
}

impl Letter {
    pub fn new(to: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            to: to.into(),
            subject: subject.into(),
            text: String::new(),
            html: None,
            headers: Vec::new(),
        }
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    /// The same with a layout. Also give the [`text`](Self::text), for who can't see that.
    pub fn html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }

    /// Another header, such as `List-Unsubscribe`.
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    fn build(self, settings: &Settings) -> Result<Message, NotSent> {
        let mailbox = |name: &str, address: &str| {
            let address = address.trim().parse();
            let address = address.map_err(|_| NotSent::never("the address is not right"))?;
            let name = Some(name.trim().to_string()).filter(|name| !name.is_empty());
            Ok::<_, NotSent>(Mailbox::new(name, address))
        };
        let mut message = Message::builder()
            .from(mailbox(settings.get("name"), settings.get("from"))?)
            .to(mailbox("", &self.to)?)
            .subject(self.subject.replace(['\r', '\n'], " "));
        if !settings.get("reply").trim().is_empty() {
            message = message.reply_to(mailbox("", settings.get("reply"))?);
        }
        let broken = |_| NotSent::never("it can't be written as a mail");
        let mut message = match self.html {
            Some(html) => message.multipart(MultiPart::alternative_plain_html(self.text, html)),
            None => message.body(self.text),
        }
        .map_err(broken)?;
        for (name, value) in self.headers {
            let name = HeaderName::new_from_ascii(name.to_string());
            let name = name.map_err(|_| NotSent::never("a header has a wrong name"))?;
            let value = value.replace(['\r', '\n'], " ");
            message
                .headers_mut()
                .insert_raw(HeaderValue::new(name, value));
        }
        Ok(message)
    }
}

/// Only a mail server on this computer itself may do without a safe connection.
fn is_here(host: &str) -> bool {
    ["localhost", "127.0.0.1", "::1"].contains(&host)
}

impl Mail {
    pub fn new() -> Self {
        Self::default()
    }

    /// Send in another way, such as a pretend one in tests. It gets the address and the whole mail.
    pub fn sent_by<F, Fut>(mut self, send: F) -> Self
    where
        F: Fn(String, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        self.instead = Some(Arc::new(move |to, mail| Box::pin(send(to, mail))));
        self
    }

    /// Whether mail can be sent now.
    pub fn is_on(&self) -> bool {
        admin().settings_of(KEY).is_some()
    }

    /// Send a mail, and wait until the mail server has it. In a request, a job or background work.
    pub async fn send(&self, letter: Letter) -> Result<(), NotSent> {
        let Some(settings) = admin().settings_of(KEY) else {
            return Err(NotSent {
                why: "the plugin Mail is off".to_string(),
                again: true,
            });
        };
        self.send_with(&settings, letter).await
    }

    async fn send_with(&self, settings: &Settings, letter: Letter) -> Result<(), NotSent> {
        let to = letter.to.trim().to_string();
        let sent = async {
            let message = letter.build(settings)?;
            match &self.instead {
                Some(send) => {
                    let done = send(to, message.formatted()).await;
                    done.map_err(|why| NotSent { why, again: true })
                }
                None => by_server(settings, message).await,
            }
        };
        let sent = sent.await;
        // One wrong address says nothing about the mail server.
        if !matches!(&sent, Err(not) if !not.again) {
            let why = sent.as_ref().err().map(|not| not.why.clone());
            *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = why;
        }
        sent
    }
}

async fn by_server(settings: &Settings, message: Message) -> Result<(), NotSent> {
    type Server = AsyncSmtpTransport<Tokio1Executor>;
    let host = settings.get("server").trim();
    let port = settings.number("port").unwrap_or(587.0) as u16;
    let certificate = |_| NotSent {
        why: "no safe connection is possible".to_string(),
        again: true,
    };
    let mut server = match port {
        _ if is_here(host) => Server::builder_dangerous(host),
        465 => Server::relay(host).map_err(certificate)?,
        _ => Server::starttls_relay(host).map_err(certificate)?,
    }
    .port(port)
    .timeout(Some(LIMIT));
    let user = settings.get("user").trim();
    if !user.is_empty() {
        let password = settings.get("password").to_string();
        server = server.credentials(Credentials::new(user.to_string(), password));
    }
    match server.build().send(message).await {
        Ok(_) => Ok(()),
        Err(error) => Err(NotSent {
            // A wrong password is also permanent, but someone can repair it.
            again: !error.is_permanent() || error.to_string().contains("535"),
            why: said(&error),
        }),
    }
}

/// The error with what caused it, in one line.
fn said(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        let more = error.to_string();
        if !text.contains(&more) {
            text = format!("{text}: {more}");
        }
        cause = error.source();
    }
    let text = text.replace(['\r', '\n'], " ");
    text.trim_end_matches('.').chars().take(300).collect()
}

/// `{ "id": 7, "form": "contact" }` as lines.
fn in_lines(data: &Value) -> String {
    let show = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    match data {
        Value::Object(all) => {
            let lines = all
                .iter()
                .map(|(key, value)| format!("{key}: {}", show(value)));
            lines.collect::<Vec<_>>().join("\n")
        }
        other => show(other),
    }
}

impl Plugin for Mail {
    fn info(&self) -> PluginInfo {
        PluginInfo::new(KEY, "Mail")
            .about("Sends mail by your own mail server, for the site and for other plugins.")
            .group("Site")
            .icon("mail")
            .try_out()
            .setting(
                Setting::text("server", "Mail server")
                    .required()
                    .help("Such as smtp.example.com. Your mail provider tells you which one."),
            )
            .setting(
                Setting::number("port", "Port")
                    .min(1.0)
                    .max(65535.0)
                    .default("587")
                    .help("587 or 465. The connection is always a safe one."),
            )
            .setting(Setting::text("user", "User"))
            .setting(Setting::secret("password", "Password"))
            .setting(
                Setting::text("from", "Sent from").required().help(
                    "The email address people see. It has to be one your mail server may use.",
                ),
            )
            .setting(Setting::text("name", "Name of the sender"))
            .setting(Setting::text("reply", "Answers go to").help("If that is another address."))
            .setting(
                Setting::text("tell", "Tell this address when something happens")
                    .help("Also gets the mail of “Try it”."),
            )
            .setting(
                Setting::long("events", "What to tell")
                    .help("One per line, such as form.sent or order.created."),
            )
    }

    fn needs(&self) -> Vec<Need> {
        vec![
            Need::ReadsPeople,
            Need::SendsTo("your mail server".to_string()),
        ]
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let server = settings.get("server").trim();
        let fits = |c: char| c.is_ascii_alphanumeric() || ".-:".contains(c);
        if !server.chars().all(fits) {
            return Err(Wrong::at(
                "server",
                "Only the name, such as smtp.example.com.",
            ));
        }
        for key in ["from", "reply", "tell"] {
            let address = settings.get(key).trim();
            if !address.is_empty() && !is_email(address) {
                return Err(Wrong::at(key, "This is not an email address."));
            }
        }
        let events = !settings.get("events").trim().is_empty();
        if events && settings.get("tell").trim().is_empty() {
            return Err(Wrong::at("tell", "Which address should hear about it?"));
        }
        Ok(())
    }

    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        let tell = ctx.get("tell").trim();
        let to = if tell.is_empty() {
            ctx.get("from").trim()
        } else {
            tell
        };
        let letter = Letter::new(to, "Your site can send mail");
        let letter = letter.text("This is a test. If you can read it, everything works.");
        self.send_with(ctx, letter).await?;
        Ok(format!(
            "A mail is on its way to {to}. Look whether it arrives, also between the spam."
        ))
    }

    async fn on_event(&self, ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        let mut wanted = ctx.get("events").lines().map(str::trim);
        if !wanted.any(|wanted| wanted == name) {
            return Ok(());
        }
        let about = admin()
            .events()
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.about.clone());
        let about = about.unwrap_or_else(|| name.to_string());
        let letter = Letter::new(ctx.get("tell"), &about);
        let letter = letter.text(format!("{about}\n\n{}\n", in_lines(data)));
        Ok(self.send_with(ctx, letter).await?)
    }

    fn health(&self, _settings: &Settings) -> Health {
        let failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        let failed = failed.as_ref();
        failed.map_or(Health::Ok, |why| {
            Health::Warning(format!("The last mail was not sent: {why}."))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_adds_headers_or_receivers() {
        let settings: Settings = [("from", "shop@a.example"), ("name", "Fern, \"the\" shop")]
            .into_iter()
            .collect();
        let letter = |to: &str| {
            Letter::new(to, "Hi\r\nBcc: eve@b.example")
                .text("x")
                .header("List-Id", "a\r\nBcc: eve@b.example")
        };
        let mail = letter("ada@a.example").build(&settings).unwrap();
        let text = String::from_utf8(mail.formatted()).unwrap();
        assert!(!text.lines().any(|line| line.starts_with("Bcc")), "{text}");
        assert_eq!(mail.envelope().to().len(), 1);
        assert!(
            letter("ada@a.example, eve@b.example")
                .build(&settings)
                .is_err()
        );
        assert!(
            letter("ada@a.example\r\nBcc: eve@b.example")
                .build(&settings)
                .is_err()
        );
    }
}
