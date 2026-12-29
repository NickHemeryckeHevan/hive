#![doc = include_str!("../README.md")]

mod money;
mod options;
mod panel;
pub mod pay;
mod shop;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use hive_admin::{
    Admin, Ctx, Event, Found, Health, Job, Need, Plugin, PluginInfo, Route, Setting, Settings,
    Wrong,
};
use hive_core::{HttpError, IntoResponse, Json, Reply, Request, abort};
use hive_db::{Db, params};
use serde_json::{Value, json};

pub use panel::Product;
pub use shop::{Cart, CartLine, NewOrder};

use panel::{Code, Order, Shelf};
use pay::{BankTransfer, Mollie, OnPickup, PayMethod, Stripe, Web};
use shop::{BOTH, DELIVERY, OrderRow, PICKUP, ProductRow, Shop};

/// The key of the plugin, and so the start of its addresses: `/_p/shop/`.
const KEY: &str = "shop";

/// A small shop in the panel: products, orders, discount codes and ways to pay.
///
/// ```ignore
/// let db = Db::from_env();
/// let admin = Hexashop::new(db.clone()).panel(Admin::new());
/// App::new().with(db).with(admin)
/// ```
pub struct Hexashop {
    shop: Shop,
}

impl Hexashop {
    /// It makes its own tables, all starting with `shop_`, next to yours.
    pub fn new(db: Db) -> Self {
        let mut shop = Shop::new(db);
        shop.methods = vec![
            Box::new(Mollie),
            Box::new(Stripe),
            Box::new(BankTransfer),
            Box::new(OnPickup),
        ];
        Self { shop }
    }

    /// Add a way to pay. One with the same key as another takes its place.
    pub fn pay_with(mut self, method: impl PayMethod) -> Self {
        self.shop.methods.retain(|m| m.key() != method.key());
        self.shop.methods.push(Box::new(method));
        self
    }

    /// Look at an order before it is made, for the rules of your own shop:
    ///
    /// ```ignore
    /// .check(|order| async move {
    ///     match is_open(&order.wanted) {
    ///         true => Ok(()),
    ///         false => Err(invalid("wanted", "We are closed then.")),
    ///     }
    /// })
    /// ```
    pub fn check<F, Fut>(mut self, check: F) -> Self
    where
        F: Fn(NewOrder) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), HttpError>> + Send + 'static,
    {
        self.shop.check = Some(Arc::new(move |order| Box::pin(check(order))));
        self
    }

    /// Put these in the shop when it starts without any product.
    ///
    /// # Panics
    /// When one of them can't be sold, such as with options that can't be read.
    pub fn start_with(mut self, products: impl IntoIterator<Item = Product>) -> Self {
        let rows = products.into_iter().enumerate().map(|(at, mut product)| {
            if product.place == 0 {
                product.place = at as i64 + 1;
            }
            let name = product.name.clone();
            ProductRow::try_from(product).unwrap_or_else(|why| panic!("{name}: {}", why.message))
        });
        self.shop.first = rows.collect();
        self
    }

    /// Send requests to payment services in another way, such as a pretend one in tests.
    pub fn web(mut self, web: Web) -> Self {
        self.shop.web = web;
        self
    }

    /// Put the shop in the panel. It is a plugin: people switch it on there.
    pub fn panel(self, admin: Admin) -> Admin {
        let shop = Arc::new(self.shop);
        admin
            .model::<Order>(Shelf(Arc::clone(&shop)))
            .model::<Product>(Shelf(Arc::clone(&shop)))
            .model::<Code>(Shelf(Arc::clone(&shop)))
            .plugin(ShopPlugin(shop))
    }
}

struct ShopPlugin(Arc<Shop>);

impl ShopPlugin {
    /// Methods that send people to a page and back.
    fn needs_site(&self, settings: &Settings) -> bool {
        let mut all = self.0.methods.iter();
        all.any(|m| m.sends_to().is_some() && m.ready(settings))
    }
}

fn answer(value: Value) -> Reply {
    let mut answer = Json(value).into_response();
    let headers = answer.headers_mut();
    headers.insert("cache-control", "no-store".parse().expect("a plain text"));
    Ok(answer)
}

/// `https://example.com`, and for trying it out also a site on this computer.
fn is_site(text: &str) -> bool {
    let text = text.strip_suffix('/').unwrap_or(text);
    let host = match (text.strip_prefix("https://"), text.strip_prefix("http://")) {
        (Some(host), _) => host,
        (_, Some(host))
            if ["localhost", "127.0.0.1"].contains(&host.split(':').next().unwrap_or_default()) =>
        {
            host
        }
        _ => return false,
    };
    let fits = |c: char| c.is_alphanumeric() || ".-:".contains(c);
    !host.is_empty() && host.chars().all(fits)
}

impl Plugin for ShopPlugin {
    fn info(&self) -> PluginInfo {
        let info = PluginInfo::new(KEY, "Hexashop")
            .about("A small shop: products, orders, stock, discount codes and payments.")
            .group("Shop")
            .icon("cart")
            .setting(Setting::switch("paused", "Take no orders for now"))
            .setting(
                Setting::text("paused-text", "What visitors read then")
                    .default("We take no orders at the moment."),
            )
            .setting(
                Setting::text("currency", "Currency")
                    .default("EUR")
                    .help("Three letters. Change it only while there are no open orders."),
            )
            .setting(Setting::number("minimum", "Smallest order").min(0.0))
            .setting(
                Setting::choice(
                    "handing-over",
                    "How people get it",
                    [PICKUP, DELIVERY, BOTH],
                )
                .default(PICKUP),
            )
            .setting(Setting::number("delivery-price", "Delivery costs").min(0.0))
            .setting(
                Setting::number("delivery-free", "Free delivery from")
                    .min(0.0)
                    .help("Empty: never free."),
            )
            .setting(
                Setting::number("delivery-vat", "VAT on delivery, in %")
                    .min(0.0)
                    .max(100.0),
            )
            .setting(Setting::switch(
                "phone-needed",
                "Always ask for a phone number",
            ))
            .setting(
                Setting::text("site", "Address of your site")
                    .help("Such as https://example.com. Needed to pay online."),
            )
            .setting(
                Setting::text("order-page", "Page of an order")
                    .default("/order")
                    .help("Where people come back to after paying, with ?order= behind it."),
            )
            .setting(
                Setting::number("bank-days", "Days to wait for a bank transfer")
                    .min(1.0)
                    .max(90.0)
                    .default("14"),
            );
        let own = self.0.methods.iter().flat_map(|m| m.settings());
        own.fold(info, PluginInfo::setting)
    }

    fn needs(&self) -> Vec<Need> {
        let services = self.0.methods.iter().filter_map(|m| m.sends_to());
        let mut needs = vec![Need::ReadsPeople];
        needs.extend(services.map(|service| {
            Need::Other(format!("Sends data to {service}, if you fill in its key."))
        }));
        needs
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let currency = settings.get("currency");
        if !currency.is_empty()
            && (currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()))
        {
            return Err(Wrong::at("currency", "Three capitals, such as EUR."));
        }
        let site = settings.get("site");
        if !site.is_empty() && !is_site(site) {
            let text = "Only https:// and the name of the site, without a page.";
            return Err(Wrong::at("site", text));
        }
        if site.is_empty() && self.needs_site(settings) {
            return Err(Wrong::at("site", "Needed to pay online."));
        }
        let page = settings.get("order-page");
        if !page.is_empty() && (!page.starts_with('/') || page.contains(['?', '#'])) {
            return Err(Wrong::at("order-page", "Start with a /, without ? or #."));
        }
        Ok(())
    }

    fn health(&self, settings: &Settings) -> Health {
        if self.0.ready(settings).next().is_none() {
            return Health::Warning("Nobody can pay yet: set up a way to pay.".to_string());
        }
        Health::Ok
    }

    fn routes(&self) -> Vec<Route> {
        let mut routes = vec![
            Route::get("catalog").per_minute(120),
            Route::post("quote").per_minute(240),
            Route::post("checkout").per_minute(12),
            Route::get("order").per_minute(60),
        ];
        let services = self.0.methods.iter().filter(|m| m.sends_to().is_some());
        // One server of the service tells about all payments.
        routes.extend(services.map(|m| Route::post(format!("pay/{}", m.key())).per_minute(600)));
        routes
    }

    async fn on_route(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        let shop = &self.0;
        match path {
            "catalog" => answer(shop.catalog(ctx).await?),
            "quote" => {
                let cart: Cart = req.json().await?;
                answer(json!(shop.quote(ctx, &cart).await?))
            }
            "checkout" => {
                let order: NewOrder = req.json().await?;
                answer(shop.checkout(ctx, order).await?)
            }
            "order" => {
                let query = req.parts.query_string().unwrap_or_default().to_string();
                let mut query = form_urlencoded::parse(query.as_bytes());
                let token = query.find(|(name, _)| name == "token");
                let token = token.map(|(_, token)| token.into_owned());
                answer(shop.order(ctx, &token.unwrap_or_default()).await?)
            }
            _ => {
                let method = path.strip_prefix("pay/").unwrap_or_default();
                let body = req.into_bytes().await?;
                let message = String::from_utf8_lossy(&body);
                // An error makes the service say it again later.
                if let Err(why) = shop.told(ctx, method, &message).await {
                    tracing::warn!("a message of {method}: {why}");
                    return Err(abort(503, "Try again later"));
                }
                answer(json!({}))
            }
        }
    }

    fn jobs(&self) -> Vec<Job> {
        let every = Duration::from_secs(5 * 60);
        vec![Job::every(every, "tidy", "Look at unpaid orders").limit(Duration::from_secs(240))]
    }

    async fn run_job(&self, ctx: &Ctx, _key: &str) -> Result<String, HttpError> {
        self.0.tidy(ctx).await
    }

    fn events(&self) -> Vec<Event> {
        vec![
            Event::new("order.created", "Someone placed an order"),
            Event::new("order.paid", "An order was paid"),
            Event::new("order.moved", "An order got another status in the panel"),
            Event::new("order.cancelled", "An order was cancelled"),
        ]
    }

    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let sql = "SELECT * FROM shop_orders WHERE LOWER(email) = $1 ORDER BY id";
        let db = self.0.db().await?;
        let orders: Vec<OrderRow> = db.all(sql, params![email.to_lowercase()]).await?;
        let found = orders.iter().map(|order| {
            let what = format!("Order {}", order.id);
            Found::new(what, order.for_events())
        });
        Ok(found.collect())
    }

    /// The order itself stays, for the books; who placed it goes. Not while it is being made.
    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        let sql = "UPDATE shop_orders SET name = '', email = '', phone = '', address = '', \
                   note = '', remark = '' \
                   WHERE LOWER(email) = $1 AND status IN ('done', 'cancelled')";
        let db = self.0.db().await?;
        Ok(db.run(sql, params![email.to_lowercase()]).await? as usize)
    }
}
