//! The whole shop through its addresses, on SQLite and, with HIVE_TEST_POSTGRES, on Postgres.
//! The payment services are pretended.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hive::hexashop::pay::{Call, Web};
use hive::hexashop::{NewOrder, Product};
use hive::hive_admin::plugins::Undo;
use hive::hive_admin::{Ctx, Front, JsonFile, Plugin, PluginInfo};
use hive::prelude::*;
use serde_json::Value;

/// Mollie and Stripe in memory.
#[derive(Clone, Default)]
struct Bank {
    payments: Arc<Mutex<HashMap<String, Value>>>,
    calls: Arc<Mutex<Vec<Call>>>,
    down: Arc<Mutex<bool>>,
}

impl Bank {
    async fn answer(self, call: Call) -> Result<(u16, String), String> {
        self.calls.lock().unwrap().push(call.clone());
        if *self.down.lock().unwrap() {
            return Ok((500, "<h1>Oops".into()));
        }
        let mut payments = self.payments.lock().unwrap();
        if call.method == Method::GET {
            let id = call.url.rsplit('/').next().unwrap();
            let found = payments.get(id).cloned();
            return Ok(found.map_or((404, "{}".into()), |p| (200, p.to_string())));
        }
        let stripe = call.url.starts_with("https://api.stripe.com/");
        let id = format!(
            "{}_{}",
            if stripe { "cs" } else { "tr" },
            payments.len() + 1000
        );
        let page = format!("https://pay.example/{id}");
        let payment = if stripe {
            let sent: HashMap<String, String> = serde_urlencoded::from_str(&call.body).unwrap();
            let amount: i64 = sent["line_items[0][price_data][unit_amount]"]
                .parse()
                .unwrap();
            json!({ "id": id, "url": page, "status": "open", "payment_status": "unpaid",
                "amount_total": amount, "currency": "eur" })
        } else {
            let sent: Value = serde_json::from_str(&call.body).unwrap();
            json!({ "id": id, "status": "open", "amount": sent["amount"],
                "_links": { "checkout": { "href": page } } })
        };
        payments.insert(id, payment.clone());
        Ok((201, payment.to_string()))
    }

    fn set(&self, id: &str, field: &str, value: impl Into<Value>) {
        self.payments.lock().unwrap().get_mut(id).unwrap()[field] = value.into();
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

/// Another plugin, that hears what happens in the shop.
#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<(String, Value)>>>);

impl Plugin for Listener {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("listener", "Listener")
    }

    async fn on_event(&self, _ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        self.0.lock().unwrap().push((name.into(), data.clone()));
        Ok(())
    }
}

struct Place {
    heard: Listener,
    c: TestClient,
    db: Db,
    bank: Bank,
    /// The settings it started with.
    all: Value,
}

fn products() -> Vec<Product> {
    let product = |name: &str, group: &str, price: f64, vat: f64| Product {
        name: name.into(),
        group: group.into(),
        price,
        vat,
        for_sale: true,
        ..Product::default()
    };
    vec![
        Product {
            options: "Size: Small, Large +2.50\nPot?: Clay +4, Tin +3\nExtra*: Card +1.50".into(),
            ..product("Fern", "Plants", 10.0, 6.0)
        },
        Product {
            stock: Some(3),
            ..product("Spade", "Tools", 24.2, 21.0)
        },
        product("Moss", "Plants", 3.33, 6.0),
        Product {
            for_sale: false,
            ..product("Secret", "Tools", 1.0, 21.0)
        },
    ]
}

/// The shop on every database, with these settings on top of the usual ones.
async fn shops(settings: Value) -> Vec<Place> {
    let mut databases = vec![Db::memory()];
    if let Ok(admin) = std::env::var("HIVE_TEST_POSTGRES") {
        let name = format!("hive_{}", uuid::Uuid::new_v4().simple());
        let make = format!("CREATE DATABASE {name}");
        Db::open(&admin).run(&make, params![]).await.unwrap();
        let url = format!("{}/{name}", admin.rsplit_once('/').unwrap().0);
        databases.push(Db::open(url));
    }
    let mut out = Vec::new();
    for db in databases {
        out.push(shop(db, &settings).await);
    }
    out
}

async fn shop(db: Db, settings: &Value) -> Place {
    let bank = Bank::default();
    let web = Web::with({
        let bank = bank.clone();
        move |call| bank.clone().answer(call)
    });
    let folder = std::env::temp_dir().join(format!("shop-{}", uuid::Uuid::new_v4().simple()));
    let admin = Admin::new()
        .front(Front::app("/nonexistent/admin.html"))
        .plugin_store(JsonFile::new(folder.join("plugins.json")))
        .login_with(|_, password| async move { Ok(password == "good") });
    let admin = Hexashop::new(db.clone())
        .web(web)
        .start_with(products())
        .check(|order: NewOrder| async move {
            match order.wanted.as_str() {
                "never" => Err(invalid("wanted", "We are closed then.")),
                _ => Ok(()),
            }
        })
        .panel(admin);
    let heard = Listener::default();
    let undo = Undo::at(folder.join("history.json"));
    let admin = admin.plugin(heard.clone()).plugin(undo);
    let config = Config::new().set("DEBUG", false).set("SECRET_KEY", "k");
    let app = App::new()
        .config(config)
        .with(db.clone())
        .with(SessionConfig::default())
        .with(admin);
    let c = TestClient::from_app(app);
    let who = json!({ "name": "rosa", "password": "good" });
    let r = c.post("/admin/api/login").json(&who).send().await;
    r.assert_status(200);

    // The whole form, as the panel sends it.
    let mut all = json!({ "handing-over": "Pickup", "currency": "EUR", "order-page": "/order",
        "paused-text": "We take no orders at the moment.", "pickup-on": "true", "mollie-key": "test_m", "stripe-key": "sk_test_s",
        "bank-account": "BE00 0000 0000 0000", "bank-name": "The shop",
        "site": "https://plants.example" });
    for (key, value) in settings.as_object().unwrap() {
        all[key] = value.clone();
    }
    let place = Place {
        heard,
        c,
        db,
        bank,
        all,
    };
    let said = place.set(json!({})).await;
    assert_eq!(said.0, 200, "{}", said.1);
    place
}

impl Place {
    /// Save these settings, on top of the first ones, and switch the shop on.
    async fn set(&self, some: Value) -> (u16, Value) {
        let mut all = self.all.clone();
        for (key, value) in some.as_object().unwrap() {
            all[key] = value.clone();
        }
        self.plugin(json!({ "on": true, "settings": all })).await
    }

    async fn plugin(&self, body: Value) -> (u16, Value) {
        let r = self.c.put("/admin/api/plugins/shop").json(&body);
        let r = r.send().await;
        (r.status().as_u16(), r.json())
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let path = format!("/_p/shop/{path}");
        let r = self.c.post(&path).json(&body).send().await;
        (r.status().as_u16(), r.json())
    }

    async fn catalog(&self) -> Value {
        self.c.get("/_p/shop/catalog").send().await.json()
    }

    async fn order(&self, token: &Value) -> Value {
        let path = format!("/_p/shop/order?token={}", token.as_str().unwrap());
        let r = self.c.get(&path).send().await;
        r.assert_status(200);
        r.json()
    }

    /// A checkout that must work.
    async fn buy(&self, body: Value) -> Value {
        let (status, said) = self.post("checkout", body).await;
        assert_eq!(status, 200, "{said}");
        said
    }

    /// A message of Mollie, as anyone could send it.
    async fn mollie_says(&self, id: &str) -> u16 {
        let r = self.c.post("/_p/shop/pay/mollie").form(&[("id", id)]);
        r.send().await.status().as_u16()
    }

    async fn stock(&self, id: i64) -> Option<i64> {
        let sql = "SELECT stock FROM shop_products WHERE id = $1";
        self.db.value(sql, params![id]).await.unwrap()
    }

    async fn item(&self, model: &str, id: &str) -> Value {
        let path = format!("/admin/api/models/{model}/item?id={id}");
        self.c.get(&path).send().await.json()
    }

    async fn save(&self, model: &str, id: &str, values: Value) -> (u16, Value) {
        let path = format!("/admin/api/models/{model}/item?id={id}");
        let body = json!({ "values": values });
        let r = self.c.put(&path).json(&body).send().await;
        (r.status().as_u16(), r.json())
    }

    async fn add(&self, model: &str, values: Value) -> (u16, Value) {
        let path = format!("/admin/api/models/{model}/items");
        let body = json!({ "values": values });
        let r = self.c.post(&path).json(&body).send().await;
        (r.status().as_u16(), r.json())
    }

    async fn run_job(&self) {
        let path = "/admin/api/plugins/shop/run";
        let job = json!({ "job": "tidy" });
        let r = self.c.post(path).json(&job).send().await;
        r.assert_status(200);
    }

    async fn make_older(&self, hours: i64) {
        let sql = "UPDATE shop_orders SET created = created - $1, asked = 0";
        let run = self.db.run(sql, params![hours * 3_600_000]).await;
        run.unwrap();
    }
}

/// An order of `count` spades of 24.20 each.
fn spades(count: i64, method: &str, once: &str) -> Value {
    json!({ "once": format!("{once}-0123456789abcdef"), "lines": [{ "product": 2, "count": count }],
        "total": 2420 * count, "name": "Ada", "email": "Ada@example.com", "method": method })
}

#[tokio::test]
async fn the_server_counts() {
    for p in shops(
        json!({ "handing-over": "Pickup or delivery", "delivery-price": "5",
        "delivery-free": "50", "delivery-vat": "21" }),
    )
    .await
    {
        let catalog = p.catalog().await;
        let names: Vec<&str> = catalog["products"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Fern", "Moss", "Spade"], "groups stay together");
        assert_eq!(catalog["products"][0]["options"][1]["pick"], "maybe");
        assert_eq!(catalog["products"][2]["left"], 3);
        assert_eq!(
            catalog["delivery"],
            json!({ "price": 500, "free_from": 5000 })
        );
        assert_eq!(catalog["methods"].as_array().unwrap().len(), 4);
        assert!(!catalog.to_string().contains("BE00"), "no settings in it");

        let options = json!({ "Size": ["Large"], "Extra": ["Card"] });
        let lines = json!([
            { "product": 1, "options": options, "count": 2, "price": 1, "each": 1 },
            { "product": 2, "count": 1 },
        ]);
        let (status, quote) = p.post("quote", json!({ "lines": lines })).await;
        assert_eq!(status, 200, "{quote}");
        assert_eq!(quote["lines"][0]["options"], json!(["Large", "Card"]));
        assert_eq!(quote["lines"][0]["each"], 1400);
        assert_eq!(quote["total"], 2800 + 2420);
        let vat = json!([{ "rate": 6.0, "amount": 158 }, { "rate": 21.0, "amount": 420 }]);
        assert_eq!(quote["vat"], vat);

        let small = json!({ "lines": [{ "product": 3, "count": 1 }], "delivery": true });
        let (_, quote) = p.post("quote", small).await;
        assert_eq!(
            (&quote["delivery"], &quote["total"]),
            (&json!(500), &json!(833))
        );
        let (_, quote) = p
            .post("quote", json!({ "lines": lines, "delivery": true }))
            .await;
        assert_eq!(quote["delivery"], 0, "free from 50");

        for (line, field) in [
            (json!({ "product": 4, "count": 1 }), "product:4"),
            (json!({ "product": 99, "count": 1 }), "product:99"),
            (json!({ "product": 1, "count": 1 }), "options:1"),
            (json!({ "product": 2, "count": 4 }), "stock:2"),
            (json!({ "product": 3, "count": 0 }), "lines"),
            (json!({ "product": 3, "count": -5 }), "lines"),
        ] {
            let (status, said) = p.post("quote", json!({ "lines": [line] })).await;
            assert_eq!(status, 422);
            assert!(said["fields"][field].is_string(), "{field}: {said}");
        }
    }
}

#[tokio::test]
async fn an_order_to_pay_later() {
    for p in shops(json!({ "minimum": "30", "phone-needed": "true" })).await {
        let mut order = spades(1, "pickup", "a");
        let refused = async |order: &Value| -> Value {
            let (status, said) = p.post("checkout", order.clone()).await;
            assert_eq!(status, 422, "{said}");
            said["fields"].clone()
        };
        order["email"] = "nobody".into();
        order["name"] = " ".into();
        let fields = refused(&order).await;
        for field in ["name", "email", "phone"] {
            assert!(fields[field].is_string(), "{fields}");
        }
        let mut order = spades(1, "pickup", "a");
        order["phone"] = "012 34 56 78".into();
        assert!(refused(&order).await["minimum"].is_string());
        order["lines"][0]["count"] = 2.into();
        assert!(
            refused(&order).await["total"].is_string(),
            "the price changed"
        );
        order["total"] = 4840.into();
        order["method"] = "gold".into();
        assert!(refused(&order).await["method"].is_string());
        order["method"] = "pickup".into();
        order["wanted"] = "never".into();
        assert!(refused(&order).await["wanted"].is_string());
        order["wanted"] = "today 18:15".into();
        assert_eq!(p.stock(2).await, Some(3), "nothing happened yet");

        // Also when someone clicks twice, or their phone tries again.
        let (first, second) = tokio::join!(p.buy(order.clone()), p.buy(order.clone()));
        assert_eq!(first, second);
        assert_eq!(p.stock(2).await, Some(1));
        assert_eq!(first["go"], Value::Null);
        let seen = p.order(&first["token"]).await;
        assert_eq!(seen["status"], "new");
        assert_eq!(seen["wanted"], "today 18:15");
        assert!(!seen.to_string().contains("example.com"), "{seen}");
        let r = p.c.get("/_p/shop/order?token=1").send().await;
        r.assert_status(404);

        // In the panel.
        let number = first["number"].to_string();
        let form = p.item("orders", &number).await;
        assert!(form.to_string().contains("2 × Spade: 48.40"), "{form}");
        let move_to = async |status: &str, paid: bool| {
            let values = json!({ "status": status, "paid": paid, "remark": "" });
            p.save("orders", &number, values).await
        };
        assert_eq!(move_to("ready", false).await.0, 200);
        assert_eq!(p.order(&first["token"]).await["status"], "ready");
        assert_eq!(move_to("unpaid", false).await.0, 422);
        assert_eq!(move_to("done", true).await.0, 200);
        assert_eq!(move_to("done", false).await.0, 422, "paid stays paid");
        let seen = p.order(&first["token"]).await;
        assert_eq!(
            (&seen["status"], &seen["paid"]),
            (&json!("done"), &json!(true))
        );
        let (status, _) = p.add("orders", json!({ "status": "new" })).await;
        assert_eq!(status, 403);
        let list = p.c.get("/admin/api/models/orders/items").send().await;
        assert_eq!(list.json::<Value>()["model"]["can_add"], false);

        // Someone asks to be forgotten; the amounts stay.
        let who = json!({ "email": "ada@example.com" });
        let found = p.c.post("/admin/api/person").json(&who).send().await;
        let found: Value = found.json();
        assert!(found.to_string().contains("Ada@example.com"), "{found}");
        let r = p.c.post("/admin/api/person/erase").json(&who).send().await;
        r.assert_status(200);
        let seen = p.order(&first["token"]).await;
        assert_eq!((&seen["name"], &seen["total"]), (&json!(""), &json!(4840)));
    }
}

#[tokio::test]
async fn paying_with_mollie() {
    for p in shops(json!({})).await {
        let placed = p.buy(spades(2, "mollie", "a")).await;
        let page = placed["go"].as_str().unwrap();
        let id = page.rsplit('/').next().unwrap();
        let sent = p.bank.calls.lock().unwrap()[0].clone();
        assert!(
            sent.headers
                .contains(&("authorization", "Bearer test_m".into()))
        );
        let body: Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(
            body["amount"],
            json!({ "currency": "EUR", "value": "48.40" })
        );
        let back = format!(
            "https://plants.example/order?order={}",
            placed["token"].as_str().unwrap()
        );
        assert_eq!(body["redirectUrl"], back);
        assert_eq!(
            body["webhookUrl"],
            "https://plants.example/_p/shop/pay/mollie"
        );
        // Someone goes back and clicks again.
        assert_eq!(p.buy(spades(2, "mollie", "a")).await, placed);
        assert_eq!(p.bank.calls(), 1);

        // Anyone can say it is paid. Only Mollie is believed.
        assert_eq!(p.mollie_says(id).await, 200);
        let seen = p.order(&placed["token"]).await;
        assert_eq!(
            (&seen["status"], &seen["go"]),
            (&json!("unpaid"), &json!(page))
        );
        assert_eq!(p.mollie_says("tr_other").await, 200);
        assert_eq!(p.mollie_says("../../x").await, 200);

        // Mollie doesn't answer: it must tell us again.
        p.bank.set(id, "status", "paid");
        *p.bank.down.lock().unwrap() = true;
        assert_eq!(p.mollie_says(id).await, 503);
        *p.bank.down.lock().unwrap() = false;
        for _ in 0..2 {
            assert_eq!(p.mollie_says(id).await, 200);
        }
        let seen = p.order(&placed["token"]).await;
        assert_eq!(
            (&seen["status"], &seen["paid"]),
            (&json!("new"), &json!(true))
        );
        assert_eq!(seen["go"], Value::Null);
        assert_eq!(p.stock(2).await, Some(1));
    }
}

#[tokio::test]
async fn paying_with_stripe_when_nobody_tells_us() {
    for p in shops(json!({})).await {
        let placed = p.buy(spades(1, "stripe", "a")).await;
        let page = placed["go"].as_str().unwrap();
        let id = page.rsplit('/').next().unwrap();
        // Another amount than we asked is not paid.
        p.bank.set(id, "payment_status", "paid");
        p.bank.set(id, "amount_total", 1);
        p.make_older(1).await;
        p.run_job().await;
        assert_eq!(p.order(&placed["token"]).await["paid"], false);
        let form = p.item("orders", &placed["number"].to_string()).await;
        assert!(
            form.to_string().contains("0.01 EUR was paid instead"),
            "{form}"
        );

        p.bank.set(id, "amount_total", 2420);
        p.make_older(1).await;
        p.run_job().await;
        assert_eq!(p.order(&placed["token"]).await["paid"], true);

        let event = json!({ "data": { "object": { "id": id } } });
        assert_eq!(p.post("pay/stripe", event).await.0, 200);
        assert_eq!(p.post("pay/stripe", json!({ "a": 1 })).await.0, 200);
    }
}

#[tokio::test]
async fn orders_that_stay_unpaid() {
    for p in shops(json!({ "bank-days": "2" })).await {
        // A payment that fails gives the stock back, once.
        let placed = p.buy(spades(2, "mollie", "a")).await;
        let page = placed["go"].as_str().unwrap();
        let id = page.rsplit('/').next().unwrap().to_string();
        let (_, said) = p.post("checkout", spades(2, "mollie", "b")).await;
        assert!(
            said["fields"]["stock:2"].is_string(),
            "kept for the first: {said}"
        );
        p.bank.set(&id, "status", "expired");
        for _ in 0..2 {
            p.mollie_says(&id).await;
        }
        assert_eq!(p.order(&placed["token"]).await["status"], "cancelled");
        assert_eq!(p.stock(2).await, Some(3));

        // Paid after all: the order opens again.
        p.bank.set(&id, "status", "paid");
        p.mollie_says(&id).await;
        assert_eq!(p.order(&placed["token"]).await["status"], "new");
        assert_eq!(p.stock(2).await, Some(1));

        // Mollie is down: no order, and nothing out of the stock.
        *p.bank.down.lock().unwrap() = true;
        let (status, said) = p.post("checkout", spades(1, "mollie", "c")).await;
        assert_eq!(status, 422);
        assert!(said["fields"]["method"].is_string());
        assert_eq!(p.stock(2).await, Some(1));

        // A bank transfer waits for two days.
        let placed = p.buy(spades(1, "bank", "d")).await;
        let seen = p.order(&placed["token"]).await;
        assert_eq!(seen["transfer"]["account"], "BE00 0000 0000 0000");
        assert_eq!(seen["status"], "unpaid");
        p.make_older(47).await;
        p.run_job().await;
        assert_eq!(p.order(&placed["token"]).await["status"], "unpaid");
        p.make_older(2).await;
        p.run_job().await;
        assert_eq!(p.order(&placed["token"]).await["status"], "cancelled");
        assert_eq!(p.stock(2).await, Some(1));

        // Cancelled in the panel, although it was paid.
        let values = json!({ "status": "cancelled", "paid": true, "remark": "Sorry" });
        assert_eq!(p.save("orders", "1", values.clone()).await.0, 200);
        assert_eq!(p.stock(2).await, Some(3));
        assert_eq!(p.save("orders", "1", values).await.0, 200);
        assert_eq!(p.stock(2).await, Some(3));
    }
}

#[tokio::test]
async fn the_last_one_is_sold_once() {
    for p in shops(json!({})).await {
        let orders = ["a", "b", "c", "d"].map(|once| p.post("checkout", spades(2, "pickup", once)));
        let mut sold = 0;
        for order in futures(orders).await {
            sold += i32::from(order.0 == 200);
        }
        assert_eq!(sold, 1);
        assert_eq!(p.stock(2).await, Some(1));
    }
}

#[tokio::test]
async fn clicking_twice_makes_one_order() {
    for p in shops(json!({})).await {
        // The first question makes the tables.
        p.catalog().await;
        for (n, method) in ["pickup", "mollie", "bank", "stripe"]
            .into_iter()
            .enumerate()
        {
            let sql = "UPDATE shop_products SET stock = 2 WHERE id = 2";
            p.db.run(sql, params![]).await.unwrap();
            let order = spades(2, method, &n.to_string());
            let clicks = [(); 4].map(|()| p.buy(order.clone()));
            let placed = futures(clicks).await;
            assert!(placed.iter().all(|one| *one == placed[0]), "{placed:?}");
            assert_eq!(p.stock(2).await, Some(0));
        }
        let sql = "SELECT COUNT(*) FROM shop_orders";
        assert_eq!(p.db.value::<i64>(sql, params![]).await.unwrap(), 4);
        assert_eq!(p.bank.calls(), 2);
    }
}

#[tokio::test]
async fn other_plugins_hear_it() {
    for p in shops(json!({})).await {
        let on = p.c.put("/admin/api/plugins/listener");
        let on = on.json(&json!({ "on": true })).send().await;
        on.assert_status(200);
        let placed = p.buy(spades(1, "mollie", "a")).await;
        let id = placed["go"].as_str().unwrap().rsplit('/').next().unwrap();
        // From the job, where there is no visitor.
        p.bank.set(id, "status", "paid");
        p.make_older(1).await;
        p.run_job().await;
        for status in ["ready", "cancelled"] {
            let values = json!({ "status": status, "paid": true, "remark": "" });
            assert_eq!(p.save("orders", "1", values).await.0, 200);
        }
        for _ in 0..100 {
            if p.heard.0.lock().unwrap().len() == 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let heard = p.heard.0.lock().unwrap().clone();
        let mut names: Vec<&str> = heard.iter().map(|(name, _)| name.as_str()).collect();
        names.sort();
        let all = [
            "order.cancelled",
            "order.created",
            "order.moved",
            "order.paid",
        ];
        assert_eq!(names, all);
        let (_, paid) = heard.iter().find(|(name, _)| name == "order.paid").unwrap();
        assert_eq!(paid["total"], 24.2);
        assert_eq!(paid["lines"][0]["name"], "Spade");
        assert_eq!(paid["email"], "Ada@example.com");
    }
}

/// All at the same moment.
async fn futures<F: Future>(all: [F; 4]) -> [F::Output; 4] {
    let [a, b, c, d] = all;
    let (a, b, c, d) = tokio::join!(a, b, c, d);
    [a, b, c, d]
}

#[tokio::test]
async fn discount_codes() {
    for p in shops(json!({})).await {
        let code = json!({ "code": "spring", "percent": "10", "most": "1", "minimum": "20",
            "active": true });
        assert_eq!(p.add("discount-codes", code.clone()).await.0, 200);
        assert_eq!(p.add("discount-codes", code).await.0, 422, "there already");
        let both = json!({ "code": "x", "percent": "10", "amount": "5", "active": true });
        assert_eq!(p.add("discount-codes", both).await.0, 422);
        let old = json!({ "code": "old", "amount": "5", "until": "2020-01-01", "active": true });
        assert_eq!(p.add("discount-codes", old).await.0, 200);
        let gift = json!({ "code": "gift", "amount": "100", "active": true });
        assert_eq!(p.add("discount-codes", gift).await.0, 200);

        let lines = json!([{ "product": 2, "count": 1 }]);
        let quote = async |code: &str, lines: &Value| {
            let cart = json!({ "lines": lines, "code": code });
            p.post("quote", cart).await.1
        };
        let good = quote(" Spring ", &lines).await;
        assert_eq!(
            (&good["discount"], &good["total"]),
            (&json!(242), &json!(2178))
        );
        assert_eq!(good["vat"], json!([{ "rate": 21.0, "amount": 378 }]));
        for (code, lines) in [
            ("old", &lines),
            ("nothing", &lines),
            ("spring", &json!([{ "product": 3, "count": 1 }])),
        ] {
            let said = quote(code, lines).await;
            assert!(said["code_problem"].is_string(), "{code}: {said}");
            assert_eq!(said["discount"], 0);
        }

        let mut order = spades(1, "pickup", "a");
        order["code"] = "SPRING".into();
        order["total"] = 2178.into();
        p.buy(order.clone()).await;
        order["once"] = "b-0123456789abcdef".into();
        let (_, said) = p.post("checkout", order).await;
        assert!(said["fields"]["code"].is_string(), "used up: {said}");
        let cancelled = json!({ "status": "cancelled", "paid": false, "remark": "" });
        p.save("orders", "1", cancelled).await;
        assert_eq!(quote("spring", &lines).await["discount"], 242, "free again");

        // Nothing left to pay.
        let mut order = spades(1, "mollie", "c");
        order["code"] = "gift".into();
        order["total"] = 0.into();
        let placed = p.buy(order).await;
        let seen = p.order(&placed["token"]).await;
        assert_eq!(
            (&seen["paid"], &seen["status"]),
            (&json!(true), &json!("new"))
        );
        assert_eq!(p.bank.calls(), 0);
    }
}

#[tokio::test]
async fn in_the_panel() {
    for p in shops(json!({})).await {
        let product = |more: Value| {
            let mut all = json!({ "name": "Rose", "price": "4,50", "vat": "6", "place": "1",
                "for_sale": true });
            for (key, value) in more.as_object().unwrap() {
                all[key] = value.clone();
            }
            all
        };
        for wrong in [
            json!({ "options": "Size Small" }),
            json!({ "price": "-1" }),
            json!({ "price": "1.005" }),
            json!({ "vat": "210" }),
            json!({ "stock": "-1" }),
            json!({ "image": "javascript:alert(1)" }),
        ] {
            assert_eq!(
                p.add("products", product(wrong.clone())).await.0,
                422,
                "{wrong}"
            );
        }
        let (status, said) = p.add("products", product(json!({ "stock": "5" }))).await;
        assert_eq!(status, 200, "{said}");
        let catalog = p.catalog().await;
        assert!(catalog.to_string().contains("\"Rose\""), "{catalog}");

        // Finding orders.
        for once in ["a", "b", "c"] {
            let mut order = spades(1, "pickup", once);
            order["name"] = format!("Person {once}").into();
            p.buy(order).await;
        }
        let list = async |query: &str| -> Value {
            let path = format!("/admin/api/models/orders/items?{query}");
            let r = p.c.get(&path).send().await;
            r.assert_status(200);
            r.json()
        };
        assert_eq!(list("q=person").await["total"], 3);
        assert_eq!(list("q=PERSON+b").await["total"], 1);
        assert_eq!(list("q=100%25").await["total"], 0);
        assert_eq!(list("q=%27%22%3B").await["total"], 0);
        assert_eq!(list("status=new").await["total"], 3);

        // Settings that can't be right.
        let set = async |key: &str, value: &str| p.set(json!({ key: value })).await.0;
        assert_eq!(set("site", "http://plants.example").await, 422);
        assert_eq!(set("site", "https://plants.example/shop").await, 422);
        assert_eq!(set("site", "").await, 422, "needed for Mollie");
        assert_eq!(set("currency", "euro").await, 422);
        assert_eq!(set("order-page", "https://bad.example").await, 422);
        assert_eq!(set("paused", "true").await, 200);
        let (_, said) = p.post("checkout", spades(1, "pickup", "z")).await;
        assert_eq!(said["fields"]["paused"], "We take no orders at the moment.");
        let off = p.plugin(json!({ "on": false })).await;
        assert_eq!(off.0, 200);
        p.c.get("/_p/shop/catalog").send().await.assert_status(404);
    }
}

#[tokio::test]
async fn what_was_deleted_comes_back() {
    for p in shops(json!({})).await {
        let on = json!({ "on": true, "settings": { "days": "30" } });
        let r = p.c.put("/admin/api/plugins/undo").json(&on).send().await;
        r.assert_status(200);
        let send = async |path: String, body: Value| -> Value {
            let r =
                p.c.post(format!("/admin/api/{path}"))
                    .json(&body)
                    .send()
                    .await;
            r.assert_status(200);
            r.json()
        };
        let undo = async |said: &Value| {
            send(
                format!("undo/{}", said["undo"].as_str().unwrap()),
                json!({}),
            )
            .await
        };

        // A product keeps its number, so carts and links find it again.
        let before = p.catalog().await;
        let old = p.item("products", "1").await;
        let gone = send("models/products/delete".into(), json!({ "ids": ["1"] })).await;
        assert_ne!(p.catalog().await, before);
        undo(&gone).await;
        assert_eq!(p.catalog().await, before);
        assert_eq!(p.item("products", "1").await, old);
        // The next one gets a number of its own.
        let rose =
            json!({ "name": "Rose", "price": "4,50", "vat": "6", "place": "1", "for_sale": true });
        let (status, added) = p.add("products", rose).await;
        assert_eq!(status, 200, "{added}");
        undo(&added).await;
        assert_eq!(p.catalog().await, before);

        // A code was used as often as before.
        let code = json!({ "code": "SPRING", "percent": "10", "active": true });
        assert_eq!(p.add("discount-codes", code).await.0, 200);
        let sql = "UPDATE shop_codes SET used = 3";
        p.db.run(sql, params![]).await.unwrap();
        let gone = send(
            "models/discount-codes/delete".into(),
            json!({ "ids": ["SPRING"] }),
        )
        .await;
        undo(&gone).await;
        let used: i64 =
            p.db.value("SELECT used FROM shop_codes", params![])
                .await
                .unwrap();
        assert_eq!(used, 3);
    }
}
