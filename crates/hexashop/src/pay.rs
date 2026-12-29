//! Ways to pay. Each is a [`PayMethod`]; write your own and add it with
//! [`Hexashop::pay_with`](crate::Hexashop::pay_with).
//!
//! What a payment service says in a message to the shop is never believed. The message only makes
//! the shop ask the service itself, so nobody can pretend that something was paid.

use std::sync::Arc;
use std::time::Duration;

use hive_admin::outside::Outside;
use hive_admin::{Setting, Settings};
use hive_core::{BoxFuture, Method};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::money;

/// What has to be paid.
pub struct Bill<'a> {
    pub settings: &'a Settings,
    pub web: &'a Web,
    /// The number of the order.
    pub number: i64,
    /// In cents.
    pub total: i64,
    /// `EUR`
    pub currency: &'a str,
    pub email: &'a str,
    /// Where the visitor comes back to.
    pub back: &'a str,
    /// Different for every order, so asking twice makes one payment.
    pub once: &'a str,
    /// Where the payment service can say that something changed.
    pub notify: &'a str,
}

/// How paying goes on.
#[derive(Debug, Clone, PartialEq)]
pub enum Start {
    /// The visitor goes to this address to pay. The service knows the payment by `reference`.
    Go { url: String, reference: String },
    /// The visitor pays by themselves, with these details. Someone ticks it off in the panel.
    Wait { details: Value },
    /// The order can be made now; it is paid when it is handed over.
    Later,
}

/// What the payment service says about a payment.
#[derive(Debug, Clone, PartialEq)]
pub enum PayState {
    /// Paid, with the amount in cents and the currency: `Paid(1250, "EUR".into())`.
    Paid(i64, String),
    /// The visitor can still pay.
    Open,
    /// Paid by the visitor, but the money is not there yet.
    Pending,
    /// It will never be paid.
    Failed,
}

pub trait PayMethod: Send + Sync + 'static {
    /// A short name in addresses: `mollie`.
    fn key(&self) -> &str;

    /// What the visitor chooses.
    fn label(&self) -> &str;

    /// What people fill in in the panel. Start every key with [`key`](Self::key) and a `-`.
    fn settings(&self) -> Vec<Setting>;

    /// Whether everything is filled in. Visitors only see the methods that are ready.
    fn ready(&self, settings: &Settings) -> bool;

    /// The service it sends data to.
    fn sends_to(&self) -> Option<&str> {
        None
    }

    fn start<'a>(&'a self, bill: &'a Bill<'a>) -> BoxFuture<'a, Result<Start, String>>;

    /// Ask the service how it is with a payment.
    fn state<'a>(
        &'a self,
        _settings: &'a Settings,
        _web: &'a Web,
        _reference: &'a str,
    ) -> BoxFuture<'a, Result<PayState, String>> {
        Box::pin(async { Ok(PayState::Open) })
    }

    /// Which payment a message of the service is about.
    fn about(&self, _message: &str) -> Option<String> {
        None
    }
}

// --- requests ---

/// A request to a payment service.
#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

type Asking = BoxFuture<'static, Result<(u16, String), String>>;

/// Sends requests to payment services, only with https and only over the public internet.
#[derive(Clone)]
pub struct Web(Arc<dyn Fn(Call) -> Asking + Send + Sync>);

impl Default for Web {
    fn default() -> Self {
        let outside = Arc::new(Outside::new());
        Self::with(move |call| {
            let outside = Arc::clone(&outside);
            async move {
                let to = outside.address(&call.url)?;
                let sent = outside.send(
                    call.method,
                    &to,
                    &call.headers,
                    call.body.into(),
                    512 * 1024,
                );
                let answer = tokio::time::timeout(Duration::from_secs(15), sent).await;
                let answer = answer.map_err(|_| "no answer in time".to_string())?;
                let answer = answer.map_err(|problem| problem.text)?;
                let body = String::from_utf8_lossy(&answer.body).into_owned();
                Ok((answer.status, body))
            }
        })
    }
}

impl Web {
    /// Another way to send requests, such as a pretend one in tests.
    pub fn with<F, Fut>(send: F) -> Self
    where
        F: Fn(Call) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(u16, String), String>> + Send + 'static,
    {
        Self(Arc::new(move |call| Box::pin(send(call))))
    }

    /// Send a request and read the JSON that comes back. Anything but a 2xx is an error.
    pub async fn json(&self, call: Call) -> Result<Value, String> {
        let (status, body) = (self.0)(call).await?;
        let read: Value = serde_json::from_str(&body).unwrap_or_default();
        if !(200..300).contains(&status) {
            // Both Mollie and Stripe say what is wrong with the request, such as a wrong key.
            let why = read["detail"]
                .as_str()
                .or(read["error"]["message"].as_str());
            let why: String = why.unwrap_or("no reason given").chars().take(200).collect();
            return Err(format!("the payment service answered {status}: {why}"));
        }
        Ok(read)
    }
}

/// Ids of payments go into addresses, so nothing odd may be in them.
fn is_id(text: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (4..=200).contains(&text.len()) && text.chars().all(fits)
}

fn id_in(answer: &Value) -> Result<String, String> {
    let id = answer["id"].as_str().filter(|id| is_id(id));
    id.map(str::to_string)
        .ok_or_else(|| "the payment service gave no id".to_string())
}

fn page_in(url: &Value) -> Result<String, String> {
    let url = url.as_str().filter(|url| url.starts_with("https://"));
    url.map(str::to_string)
        .ok_or_else(|| "the payment service gave no page to pay on".to_string())
}

// --- Mollie ---

/// Bancontact, iDEAL, cards and more, through [Mollie](https://www.mollie.com).
#[derive(Debug, Default)]
pub struct Mollie;

impl Mollie {
    fn call(settings: &Settings, method: Method, path: &str) -> Call {
        Call {
            method,
            url: format!("https://api.mollie.com/v2/payments{path}"),
            headers: vec![(
                "authorization",
                format!("Bearer {}", settings.get("mollie-key")),
            )],
            body: String::new(),
        }
    }
}

impl PayMethod for Mollie {
    fn key(&self) -> &str {
        "mollie"
    }

    fn label(&self) -> &str {
        "Pay online"
    }

    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::secret("mollie-key", "Mollie: API key")
                .help("Starts with live_, or with test_ to try it without real money."),
        ]
    }

    fn ready(&self, settings: &Settings) -> bool {
        !settings.get("mollie-key").is_empty()
    }

    fn sends_to(&self) -> Option<&str> {
        Some("Mollie")
    }

    fn start<'a>(&'a self, bill: &'a Bill<'a>) -> BoxFuture<'a, Result<Start, String>> {
        Box::pin(async move {
            let mut call = Self::call(bill.settings, Method::POST, "");
            call.headers
                .push(("content-type", "application/json".into()));
            call.headers
                .push(("idempotency-key", bill.once.to_string()));
            call.body = json!({
                "amount": { "currency": bill.currency, "value": money::plain(bill.total) },
                "description": format!("Order {}", bill.number),
                "redirectUrl": bill.back,
                "webhookUrl": bill.notify,
            })
            .to_string();
            let answer = bill.web.json(call).await?;
            Ok(Start::Go {
                url: page_in(&answer["_links"]["checkout"]["href"])?,
                reference: id_in(&answer)?,
            })
        })
    }

    fn state<'a>(
        &'a self,
        settings: &'a Settings,
        web: &'a Web,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<PayState, String>> {
        Box::pin(async move {
            let call = Self::call(settings, Method::GET, &format!("/{reference}"));
            let answer = web.json(call).await?;
            Ok(match answer["status"].as_str().unwrap_or_default() {
                "paid" => {
                    let amount = &answer["amount"];
                    let value = amount["value"].as_str().and_then(|v| v.parse().ok());
                    let cents = value.and_then(|v: f64| money::cents(v, "").ok());
                    let currency = amount["currency"].as_str().unwrap_or_default();
                    PayState::Paid(cents.unwrap_or(-1), currency.to_uppercase())
                }
                "canceled" | "expired" | "failed" => PayState::Failed,
                "pending" | "authorized" => PayState::Pending,
                _ => PayState::Open,
            })
        })
    }

    fn about(&self, message: &str) -> Option<String> {
        let mut fields = form_urlencoded::parse(message.as_bytes());
        fields
            .find(|(name, _)| name == "id")
            .map(|(_, id)| id.into_owned())
    }
}

// --- Stripe ---

/// Cards, wallets and more, on the payment page of [Stripe](https://stripe.com).
#[derive(Debug, Default)]
pub struct Stripe;

impl Stripe {
    fn call(settings: &Settings, method: Method, path: &str) -> Call {
        Call {
            method,
            url: format!("https://api.stripe.com/v1/checkout/sessions{path}"),
            headers: vec![(
                "authorization",
                format!("Bearer {}", settings.get("stripe-key")),
            )],
            body: String::new(),
        }
    }
}

impl PayMethod for Stripe {
    fn key(&self) -> &str {
        "stripe"
    }

    fn label(&self) -> &str {
        "Pay by card"
    }

    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::secret("stripe-key", "Stripe: secret key")
                .help("Starts with sk_live_, or with sk_test_ to try it without real money."),
        ]
    }

    fn ready(&self, settings: &Settings) -> bool {
        !settings.get("stripe-key").is_empty()
    }

    fn sends_to(&self) -> Option<&str> {
        Some("Stripe")
    }

    fn start<'a>(&'a self, bill: &'a Bill<'a>) -> BoxFuture<'a, Result<Start, String>> {
        Box::pin(async move {
            let mut call = Self::call(bill.settings, Method::POST, "");
            let kind = "application/x-www-form-urlencoded";
            call.headers.push(("content-type", kind.into()));
            call.headers
                .push(("idempotency-key", bill.once.to_string()));
            // One line for the whole order: Stripe doesn't know our discounts.
            call.body = form_urlencoded::Serializer::new(String::new())
                .append_pair("mode", "payment")
                .append_pair("success_url", bill.back)
                .append_pair("cancel_url", bill.back)
                .append_pair("client_reference_id", &bill.number.to_string())
                .append_pair("customer_email", bill.email)
                .append_pair("line_items[0][quantity]", "1")
                .append_pair(
                    "line_items[0][price_data][currency]",
                    &bill.currency.to_lowercase(),
                )
                .append_pair(
                    "line_items[0][price_data][unit_amount]",
                    &bill.total.to_string(),
                )
                .append_pair(
                    "line_items[0][price_data][product_data][name]",
                    &format!("Order {}", bill.number),
                )
                .finish();
            let answer = bill.web.json(call).await?;
            Ok(Start::Go {
                url: page_in(&answer["url"])?,
                reference: id_in(&answer)?,
            })
        })
    }

    fn state<'a>(
        &'a self,
        settings: &'a Settings,
        web: &'a Web,
        reference: &'a str,
    ) -> BoxFuture<'a, Result<PayState, String>> {
        Box::pin(async move {
            let call = Self::call(settings, Method::GET, &format!("/{reference}"));
            let answer = web.json(call).await?;
            let text = |name: &str| answer[name].as_str().unwrap_or_default();
            Ok(match (text("payment_status"), text("status")) {
                ("paid", _) => PayState::Paid(
                    answer["amount_total"].as_i64().unwrap_or(-1),
                    text("currency").to_uppercase(),
                ),
                (_, "expired") => PayState::Failed,
                (_, "complete") => PayState::Pending,
                _ => PayState::Open,
            })
        })
    }

    fn about(&self, message: &str) -> Option<String> {
        #[derive(Deserialize)]
        struct Message {
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            object: Object,
        }
        #[derive(Deserialize)]
        struct Object {
            id: String,
        }
        let message: Message = serde_json::from_str(message).ok()?;
        Some(message.data.object.id)
    }
}

// --- without a service ---

/// The visitor transfers the money. Someone looks at the bank account and ticks "Paid".
#[derive(Debug, Default)]
pub struct BankTransfer;

impl PayMethod for BankTransfer {
    fn key(&self) -> &str {
        "bank"
    }

    fn label(&self) -> &str {
        "Bank transfer"
    }

    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::text("bank-account", "Bank transfer: account number")
                .help("Empty: visitors can't choose this."),
            Setting::text("bank-name", "Bank transfer: name of the account"),
        ]
    }

    fn ready(&self, settings: &Settings) -> bool {
        !settings.get("bank-account").is_empty()
    }

    fn start<'a>(&'a self, bill: &'a Bill<'a>) -> BoxFuture<'a, Result<Start, String>> {
        let details = json!({
            "account": bill.settings.get("bank-account"),
            "name": bill.settings.get("bank-name"),
            "message": format!("Order {}", bill.number),
        });
        Box::pin(async move { Ok(Start::Wait { details }) })
    }
}

/// The visitor pays when they get their order.
#[derive(Debug, Default)]
pub struct OnPickup;

impl PayMethod for OnPickup {
    fn key(&self) -> &str {
        "pickup"
    }

    fn label(&self) -> &str {
        "Pay when you get it"
    }

    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch(
            "pickup-on",
            "People can pay when they get their order",
        )]
    }

    fn ready(&self, settings: &Settings) -> bool {
        settings.is_on("pickup-on")
    }

    fn start<'a>(&'a self, _bill: &'a Bill<'a>) -> BoxFuture<'a, Result<Start, String>> {
        Box::pin(async { Ok(Start::Later) })
    }
}
