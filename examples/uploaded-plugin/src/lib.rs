//! Sends a message to a chat when a large order comes in, and counts orders per day.
//!
//! `cargo build --release --target wasm32-unknown-unknown` makes
//! `target/wasm32-unknown-unknown/release/order_signal.wasm`, the file to upload.

use hive_plugin::{App, Error, Fetch, Page, Plugin, Request, Result, Screen, Value, json};

#[derive(Default)]
pub struct Signal;

hive_plugin::export!(Signal, "plugin.json");

fn tell(app: &App, text: &str) -> Result<()> {
    let message = Fetch::post(app.setting("url")).json(&json!({ "text": text }))?;
    app.fetch(&message)?.good().map(drop)
}

/// `days/2026-12-29`
fn today(app: &App) -> String {
    format!("days/{}", &app.now()[..10])
}

impl Plugin for Signal {
    fn event(&self, app: &App, _name: &str, order: &Value) -> Result<()> {
        app.add(&today(app), 1.0)?;
        let total = order["total"].as_f64().unwrap_or_default();
        if total <= app.number("above").unwrap_or_default() {
            return Ok(());
        }
        // Not who ordered: that is nobody's business in a chat.
        tell(app, &format!("A new order of {total:.2}"))?;
        app.emit("signal.sent", json!({ "total": total }))
    }

    fn route(&self, app: &App, _request: &Request) -> Result<Page> {
        let orders = app.get(&today(app))?.as_f64().unwrap_or_default();
        Ok(Page::json(&json!({ "orders": orders }))?.keep_seconds(60))
    }

    fn job(&self, app: &App, _key: &str) -> Result<String> {
        let year: u32 = app.now()[..4]
            .parse()
            .map_err(|_| Error::from("What year is it?"))?;
        let oldest = format!("days/{}{}", year - 1, &app.now()[4..10]);
        let mut old = app.names("days/")?;
        old.retain(|day| *day < oldest);
        for day in &old {
            app.set(day, Value::Null)?;
        }
        Ok(format!("{} days forgotten.", old.len()))
    }

    fn try_out(&self, app: &App) -> Result<String> {
        tell(app, "This is only a test.")?;
        Ok("The message is sent.".to_string())
    }

    fn screen(&self, app: &App) -> Result<Screen> {
        let mut rows = Vec::new();
        for day in app.names("days/")?.iter().rev().take(31) {
            let orders = app.get(day)?.as_f64().unwrap_or_default();
            rows.push(vec![day.replace("days/", ""), orders.to_string()]);
        }
        Ok(Screen::new().table(&["Day", "Orders"], rows, "No orders yet."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hive_plugin::{Pretend, Sent};

    #[test]
    fn only_large_orders_give_a_message() {
        let app = Pretend::new()
            .setting("url", "https://chat.example.com/in")
            .setting("above", "100")
            .answer(200, "ok");
        Signal
            .event(&app, "order.created", &json!({ "total": 20 }))
            .unwrap();
        assert_eq!(app.sent(), []);
        Signal
            .event(&app, "order.created", &json!({ "total": 250 }))
            .unwrap();
        let sent = app.sent();
        let Sent::Fetch(message) = &sent[0] else {
            panic!("{sent:?}")
        };
        assert_eq!(message["body"], r#"{"text":"A new order of 250.00"}"#);
        let event = Sent::Event("signal.sent".into(), json!({ "total": 250.0 }));
        assert_eq!(sent[1], event);

        let page = Signal.route(&app, &Request::default()).unwrap();
        assert_eq!(page.body, r#"{"orders":2.0}"#);
        let wrong = Signal.event(&app, "order.created", &json!({ "total": 250 }));
        assert_eq!(wrong, Err("no connection".into()));
    }

    #[test]
    fn old_days_are_forgotten() {
        let app = Pretend::new().at("2026-12-29T03:00:00Z", 1_798_513_200);
        for day in ["days/2025-12-28", "days/2025-12-29", "days/2026-12-28"] {
            app.set(day, 3).unwrap();
        }
        assert_eq!(Signal.job(&app, "tidy").unwrap(), "1 days forgotten.");
        assert_eq!(app.names("days/").unwrap().len(), 2);
    }
}
