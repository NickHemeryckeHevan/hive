//! The admin panel in all its fronts, on the same made-up data.
//!
//! `cargo run -p hive-admin-demo` shows the static one. For another, build it first, and name it:
//! `(cd examples/admin-react && npm install && npm run build)`, then
//! `cargo run -p hive-admin-demo -- react`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use hive::hive_admin::plugins::{Maintenance, Redirects, SignIn, Undo, Webhook};
use hive::hive_admin::{Cell, Ctx, Head, Plugin, PluginInfo, Screen, Setting, Settings, Uploads};
use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(group = "Shop", waiting("status", "new"))]
struct Order {
    id: i64,
    #[admin(title)]
    customer: String,
    #[admin(choices("new", "packed", "sent"))]
    status: String,
    total: f64,
    #[admin(date)]
    ordered_on: String,
    #[admin(long, optional, help = "Only we see this")]
    note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(group = "Shop")]
struct Product {
    id: i64,
    name: String,
    price: f64,
    stock: i64,
    #[admin(help = "Shown in the shop")]
    for_sale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(group = "People")]
struct Customer {
    #[admin(id, manual, label = "Email")]
    email: String,
    #[admin(title)]
    name: String,
    newsletter: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(group = "People", no_add, waiting("answered", "false"))]
struct Message {
    id: i64,
    #[admin(title)]
    subject: String,
    #[admin(readonly)]
    from: String,
    #[admin(long)]
    text: String,
    answered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(group = "Content")]
struct Article {
    id: i64,
    title: String,
    #[admin(choices("draft", "published"))]
    status: String,
    #[admin(date)]
    publish_on: Option<String>,
    #[admin(long, optional, help = "Markdown is fine")]
    body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(group = "Content", plural = "Log", readonly)]
struct LogLine {
    id: i64,
    text: String,
}

type Orders = Arc<MemoryTable<Order>>;

/// A plugin of this app itself: it tells a search engine that the site is yours.
struct Verification;

impl Plugin for Verification {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("verification", "Site verification")
            .about("Shows a search engine that this site is yours.")
            .group("Site")
            .icon("shield")
            .setting(Setting::text("code", "Code").required())
            .setting(Setting::switch("hide", "Keep search engines away"))
    }

    fn head(&self, settings: &Settings, head: &mut Head) {
        head.meta("site-verification", settings.get("code"));
        if settings.is_on("hide") {
            head.meta("robots", "noindex");
        }
    }
}

const PAGE: &str = "<!doctype html>
<html lang=\"en\"><head><meta charset=\"utf-8\"><title>Plant shop</title></head>
<body><h1>Plant shop</h1>
<form method=\"post\" action=\"/order\"><label>Your name <input name=\"customer\" required></label>
<button>Order a fern</button></form>
<p><a href=\"/admin/\">Admin</a></p></body></html>";

#[get("/")]
async fn shop() -> Html<&'static str> {
    Html(PAGE)
}

#[derive(Deserialize)]
struct NewOrder {
    customer: String,
}

#[post("/order")]
async fn order(form: Form<NewOrder>) -> Reply {
    let orders = state::<Orders>();
    let new = {
        let mut all = orders.items();
        let id = all.iter().map(|o| o.id).max().unwrap_or(0) + 1;
        all.push(sale(id, &form.customer, "new", 12.5, "2026-12-29"));
        all[all.len() - 1].clone()
    };
    // Plugins hear about it, in the background.
    admin().event("order.created", &new);
    redirect("/")
}

/// The sign on the door. It has a page of its own in the panel, for what a text or a table can't do.
#[derive(Default)]
struct Sign(Mutex<bool>);

const SIGN: &str = r#"<!doctype html><html lang="en"><head><title>Door sign</title>
<link rel="stylesheet" href="../panel.css"><script type="module" src="sign.js"></script></head>
<body class="hive-admin"><p>The sign says <b id="says"></b>.</p><button id="turn">Turn it</button></body></html>"#;

const SIGN_JS: &str = "
const show = async (how) => { says.textContent = (await (await fetch('sign', how)).json()).open ? 'open' : 'closed' }
turn.addEventListener('click', () => show({ method: 'POST' }))
await show()";

impl Plugin for Sign {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("sign", "Door sign")
            .about("Open or closed.")
            .group("Shop")
            .icon("clock")
            .screen("Door sign")
    }

    async fn screen(&self, _ctx: &Ctx) -> Result<Screen, HttpError> {
        Ok(Screen::new().page("page", "The door sign"))
    }

    async fn on_panel(&self, _ctx: &Ctx, path: &str, req: Request) -> Reply {
        match path {
            "page" => Ok(Html(SIGN).into_response()),
            "sign.js" => Ok(SIGN_JS
                .into_response()
                .header("content-type", "text/javascript")),
            "sign" => {
                let mut open = self.0.lock().unwrap();
                *open ^= req.method() == Method::POST;
                Ok(json!({ "open": *open }).into_response())
            }
            _ => Err(HttpError::not_found("Not Found")),
        }
    }
}

/// For the screen "Stock report" of the fronts.
#[get("/report")]
async fn report() -> Html<&'static str> {
    Html(
        "<!doctype html><title>Stock report</title><h1>Stock report</h1><p>All plants are in stock.</p>",
    )
}

fn sale(id: i64, customer: &str, status: &str, total: f64, ordered_on: &str) -> Order {
    Order {
        id,
        customer: customer.into(),
        status: status.into(),
        total,
        ordered_on: ordered_on.into(),
        note: String::new(),
    }
}

fn panel(front: Front, orders: Orders, uploads: Uploads, undo: Undo) -> Admin {
    let product = |id, name: &str, price, stock| Product {
        id,
        name: name.into(),
        price,
        stock,
        for_sale: stock > 0,
    };
    let customer = |email: &str, name: &str| Customer {
        email: email.into(),
        name: name.into(),
        newsletter: true,
    };
    let message = |id, subject: &str, from: &str, answered| Message {
        id,
        subject: subject.into(),
        from: from.into(),
        text: "Hello, I have a question about this.".into(),
        answered,
    };
    let article = |id, title: &str, status: &str| Article {
        id,
        title: title.into(),
        status: status.into(),
        publish_on: Some("2027-01-15".into()),
        body: String::new(),
    };
    let log = |id, text: &str| LogLine {
        id,
        text: text.into(),
    };
    let report = Cell::new("report", "Stock report")
        .icon("chart")
        .group("Shop");
    let report = match front {
        Front::Static => report.url("/report"),
        // The fronts have a screen of their own for it.
        Front::App { .. } => report,
    };
    Admin::new()
        .title("Plant shop")
        .per_page(10)
        .front(front)
        .model::<Order>(orders)
        .model::<Product>(MemoryTable::new([
            product(1, "Fern", 12.5, 14),
            product(2, "Ivy", 8.0, 31),
            product(3, "Olive tree", 89.0, 3),
            product(4, "Moss carpet", 24.9, 0),
        ]))
        .cell(report)
        .model::<Customer>(MemoryTable::new([
            customer("ada@example.com", "Ada Moreau"),
            customer("jon@example.com", "Jon Berg"),
        ]))
        .model::<Message>(MemoryTable::new([
            message(1, "Does ivy like shade?", "jon@example.com", false),
            message(2, "Opening hours", "ada@example.com", true),
        ]))
        .model::<Article>(MemoryTable::new([
            article(1, "How leaves breathe", "published"),
            article(2, "Repotting in spring", "draft"),
        ]))
        .model::<LogLine>(MemoryTable::new([
            log(1, "Prices updated"),
            log(2, "Backup made"),
        ]))
        .plugin(Redirects::new())
        .plugin(Maintenance::new())
        .plugin(Verification)
        .plugin(Webhook::new())
        .plugin(undo)
        .plugin(SignIn::new())
        .plugin(Sign::default())
        // `examples/uploaded-plugin` is one to try.
        .uploads(uploads)
        .event("order.created", "Someone placed an order")
}

fn app(front: Front, config: Config) -> App {
    let names = [
        "Ada Moreau",
        "Jon Berg",
        "Mira Holt",
        "Sam Okafor",
        "Lin Zhou",
    ];
    let orders: Orders = Arc::new(MemoryTable::new((1..=23).map(|id| {
        let status = match id {
            21.. => "new",
            16.. => "packed",
            _ => "sent",
        };
        let name = names[id as usize % names.len()];
        let day = format!("2026-12-{:02}", id + 4);
        sale(id, name, status, 7.5 * id as f64, &day)
    })));
    let folder = config.get("ADMIN_UPLOADS").and_then(|v| v.as_str());
    let uploads = Uploads::new(folder.unwrap_or("data/plugins"));
    let history = config.get("ADMIN_HISTORY").and_then(|v| v.as_str());
    let undo = Undo::at(history.unwrap_or("data/admin-history.json"));
    App::new()
        .config(config)
        .state(Orders::clone(&orders))
        .with(SessionConfig::default())
        .with(panel(front, orders, uploads, undo))
}

#[tokio::main]
async fn main() -> Result<(), HiveError> {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let built = |page: &str| Front::app(examples.join(page));
    let front = match std::env::args().nth(1).as_deref() {
        None | Some("static") => Front::Static,
        Some("react") => built("admin-react/dist/admin.html"),
        Some("vue") => built("admin-vue/dist/admin.html"),
        Some("svelte") => built("admin-svelte/dist/admin.html"),
        Some("angular") => built("admin-angular/dist/browser/index.html"),
        Some(other) => {
            eprintln!("no front `{other}`: choose static, react, vue, svelte or angular");
            std::process::exit(2);
        }
    };
    app(front, Config::from_env()).run("127.0.0.1:5000").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_order_shows_up_in_the_panel() {
        let config = Config::new()
            .set("SECRET_KEY", "test")
            .set("ADMIN_PASSWORD", "test")
            .set("ADMIN_PLUGINS_FILE", "/nonexistent/plugins.json")
            .set("ADMIN_UPLOADS", "/nonexistent/plugins")
            .set("ADMIN_HISTORY", "/nonexistent/history.json");
        let c = TestClient::from_app(app(Front::Static, config));
        c.post("/order")
            .form(&[("customer", "Nadia")])
            .send()
            .await
            .assert_status(302);
        c.post("/admin/login")
            .form(&[("name", "admin"), ("password", "test")])
            .send()
            .await
            .assert_status(303);
        let list = c.get("/admin/orders/?sort=-id").send().await.text();
        assert!(list.contains(">Nadia</a></td>"), "{list}");
        let home = c.get("/admin/").send().await.text();
        assert!(home.contains("5 waiting"), "4 orders and 1 message: {home}");
    }
}
