//! Counting a cart, and what happens to an order.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use hive_admin::{Settings, admin};
use hive_core::{BoxFuture, HttpError, OrAbort, abort, invalid};
use hive_db::{Db, Tx, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::money;
use crate::options::{self, Chosen, Group};
use crate::pay::{Bill, PayMethod, PayState, Start, Web};

const MOST_LINES: usize = 100;
const MOST_COUNT: i64 = 999;
/// While someone waits on the page of their order, the payment service is asked this often.
const ASK_AGAIN: i64 = 8_000;
const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;

pub(crate) type Checker =
    Arc<dyn Fn(NewOrder) -> BoxFuture<'static, Result<(), HttpError>> + Send + Sync + 'static>;

pub(crate) struct Shop {
    db: Db,
    made: OnceCell<()>,
    /// What an empty shop starts with.
    pub first: Vec<ProductRow>,
    pub methods: Vec<Box<dyn PayMethod>>,
    pub web: Web,
    pub check: Option<Checker>,
}

/// An order someone wants to place, for [`Hexashop::check`](crate::Hexashop::check).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewOrder {
    pub name: String,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub note: String,
    /// When they want it, as your site sends it.
    pub wanted: String,
    /// `mollie`, `stripe`, `bank`, `pickup` or one of your own.
    pub method: String,
    /// In cents, as the visitor saw it.
    pub total: i64,
    /// Made by the site, new for every order.
    pub once: String,
    #[serde(flatten)]
    pub cart: Cart,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Cart {
    pub lines: Vec<CartLine>,
    pub code: String,
    /// Bring it to `address`, instead of picking it up.
    pub delivery: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CartLine {
    pub product: i64,
    /// `{"Size": ["Large"]}`
    #[serde(default)]
    pub options: BTreeMap<String, Vec<String>>,
    pub count: i64,
}

/// One line of an order. Amounts are in cents and include VAT.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub product: i64,
    pub name: String,
    pub options: Vec<String>,
    pub count: i64,
    pub each: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vat {
    /// In percent.
    pub rate: f64,
    pub amount: i64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Quote {
    pub lines: Vec<Line>,
    pub sum: i64,
    pub discount: i64,
    pub delivery: i64,
    pub total: i64,
    pub vat: Vec<Vat>,
    pub code_problem: Option<String>,
    /// How many of each product with a stock.
    #[serde(skip)]
    counts: BTreeMap<i64, i64>,
    /// The code that gave the discount.
    #[serde(skip)]
    code: String,
}

// --- rows ---

/// A product as it is in the database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProductRow {
    #[serde(skip_serializing)]
    pub id: i64,
    pub name: String,
    #[serde(rename = "grp")]
    pub group: String,
    pub about: String,
    pub image: String,
    pub price: i64,
    /// In hundredths of a percent.
    pub vat: i64,
    pub stock: Option<i64>,
    pub options: String,
    pub place: i64,
    pub for_sale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CodeRow {
    pub code: String,
    /// In hundredths of a percent.
    pub percent: Option<i64>,
    pub amount: Option<i64>,
    pub minimum: Option<i64>,
    pub until: Option<String>,
    pub most: Option<i64>,
    pub used: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct OrderRow {
    pub id: i64,
    pub token: String,
    pub created: i64,
    pub status: String,
    pub paid: bool,
    pub method: String,
    pub reference: Option<String>,
    pub details: String,
    pub name: String,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub note: String,
    pub wanted: String,
    pub code: String,
    pub lines: String,
    pub sum: i64,
    pub discount: i64,
    pub delivery: i64,
    pub total: i64,
    pub vat: String,
    pub currency: String,
    pub remark: String,
}

impl OrderRow {
    pub fn lines(&self) -> Vec<Line> {
        serde_json::from_str(&self.lines).unwrap_or_default()
    }

    pub fn vat(&self) -> Vec<Vat> {
        serde_json::from_str(&self.vat).unwrap_or_default()
    }

    fn details(&self) -> Value {
        serde_json::from_str(&self.details).unwrap_or_default()
    }

    /// What the visitor sees of their own order.
    pub fn for_visitor(&self) -> Value {
        json!({
            "number": self.id,
            "status": self.status,
            "paid": self.paid,
            "created": self.created,
            "currency": self.currency,
            "name": self.name,
            "wanted": self.wanted,
            "method": self.method,
            "transfer": self.details().get("transfer"),
            "go": self.details().get("go").filter(|_| self.status == "unpaid"),
            "lines": self.lines(),
            "sum": self.sum,
            "discount": self.discount,
            "delivery": self.delivery,
            "total": self.total,
            "vat": self.vat(),
        })
    }

    /// What other plugins hear.
    pub fn for_events(&self) -> Value {
        json!({
            "number": self.id,
            "status": self.status,
            "paid": self.paid,
            "name": self.name,
            "email": self.email,
            "phone": self.phone,
            "address": self.address,
            "note": self.note,
            "wanted": self.wanted,
            "method": self.method,
            "currency": self.currency,
            "total": money::amount(self.total),
            "lines": self.lines().iter().map(|line| json!({
                "name": line.name,
                "options": line.options,
                "count": line.count,
                "total": money::amount(line.total),
            })).collect::<Vec<_>>(),
        })
    }
}

pub(crate) fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

/// The day of a time in milliseconds, in UTC: `2026-12-29`.
pub(crate) fn day(at: i64) -> String {
    // Days since 1970 as a date, by Howard Hinnant's `civil_from_days`.
    let days = at.div_euclid(DAY) + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

const TABLES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS shop_products (id {id}, name TEXT NOT NULL, grp TEXT NOT NULL, \
     about TEXT NOT NULL, image TEXT NOT NULL, price BIGINT NOT NULL, vat BIGINT NOT NULL, \
     stock BIGINT, options TEXT NOT NULL, place BIGINT NOT NULL, for_sale BOOLEAN NOT NULL)",
    "CREATE TABLE IF NOT EXISTS shop_codes (code TEXT PRIMARY KEY, percent BIGINT, amount BIGINT, \
     minimum BIGINT, until TEXT, most BIGINT, used BIGINT NOT NULL, active BOOLEAN NOT NULL)",
    "CREATE TABLE IF NOT EXISTS shop_orders (id {id}, token TEXT NOT NULL UNIQUE, \
     once TEXT NOT NULL UNIQUE, created BIGINT NOT NULL, status TEXT NOT NULL, \
     paid BOOLEAN NOT NULL, method TEXT NOT NULL, reference TEXT, asked BIGINT NOT NULL, \
     details TEXT NOT NULL, name TEXT NOT NULL, email TEXT NOT NULL, phone TEXT NOT NULL, \
     address TEXT NOT NULL, note TEXT NOT NULL, wanted TEXT NOT NULL, code TEXT NOT NULL, \
     lines TEXT NOT NULL, sum BIGINT NOT NULL, discount BIGINT NOT NULL, delivery BIGINT NOT NULL, \
     total BIGINT NOT NULL, vat TEXT NOT NULL, currency TEXT NOT NULL, remark TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS shop_orders_status ON shop_orders (status, created)",
    "CREATE INDEX IF NOT EXISTS shop_orders_reference ON shop_orders (reference)",
];

impl Shop {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            made: OnceCell::new(),
            first: Vec::new(),
            methods: Vec::new(),
            web: Web::default(),
            check: None,
        }
    }

    /// The database, with the tables of the shop in it.
    pub async fn db(&self) -> Result<&Db, HttpError> {
        let id = match self.db.is_postgres() {
            true => "BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
            // A number is never used again, also not after the last one was deleted.
            false => "INTEGER PRIMARY KEY AUTOINCREMENT",
        };
        let make = || async {
            for sql in TABLES {
                let sql = sql.replace("{id}", id);
                // Two servers that start together can both try to make it.
                if let Err(first) = self.db.run(&sql, params![]).await {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    self.db.run(&sql, params![]).await.map_err(|_| first)?;
                }
            }
            if !self.first.is_empty() {
                let tx = self.db.begin().await?;
                let sql = "SELECT COUNT(*) FROM shop_products";
                if tx.value::<i64>(sql, params![]).await? == 0 {
                    for product in &self.first {
                        tx.insert::<ProductRow>("shop_products", product).await?;
                    }
                }
                tx.commit().await?;
            }
            Ok::<_, HttpError>(())
        };
        self.made.get_or_try_init(make).await?;
        Ok(&self.db)
    }

    pub async fn products(&self) -> Result<Vec<ProductRow>, HttpError> {
        let sql = "SELECT * FROM shop_products WHERE for_sale = $1 ORDER BY place, id";
        Ok(self.db().await?.all(sql, params![true]).await?)
    }

    pub fn ready<'a>(&'a self, settings: &'a Settings) -> impl Iterator<Item = &'a dyn PayMethod> {
        let has_site = !settings.get("site").is_empty();
        let all = self.methods.iter().map(|m| &**m);
        // Those of a service send the visitor away, and must be able to send them back.
        all.filter(move |m| m.ready(settings) && (m.sends_to().is_none() || has_site))
    }

    pub async fn catalog(&self, settings: &Settings) -> Result<Value, HttpError> {
        let products = self.products().await?;
        // Those of one group stand together, in the order of the first of each.
        let mut groups: Vec<(&str, Vec<&ProductRow>)> = Vec::new();
        for product in &products {
            let name = product.group.as_str();
            match groups.iter_mut().find(|(group, _)| *group == name) {
                Some((_, all)) => all.push(product),
                None => groups.push((name, vec![product])),
            }
        }
        let products = groups.into_iter().flat_map(|(_, all)| all).map(|p| {
            let options: Vec<Group> = options::read(&p.options).unwrap_or_default();
            json!({
                "id": p.id,
                "name": p.name,
                "group": p.group,
                "about": p.about,
                "image": p.image,
                "price": p.price,
                "left": p.stock.map(|left| left.max(0)),
                "options": options,
            })
        });
        let products: Vec<Value> = products.collect();
        let methods = self.ready(settings);
        let methods = methods.map(|m| json!({ "key": m.key(), "label": m.label() }));
        let how = settings.get("handing-over");
        Ok(json!({
            "currency": currency(settings),
            "paused": settings.is_on("paused").then(|| settings.get("paused-text")),
            "minimum": of(settings, "minimum"),
            "pickup": how != DELIVERY,
            "delivery": (how != PICKUP).then(|| json!({
                "price": of(settings, "delivery-price"),
                "free_from": Some(of(settings, "delivery-free")).filter(|free| *free > 0),
            })),
            "methods": methods.collect::<Vec<_>>(),
            "products": products,
        }))
    }

    /// What a cart costs. Everything is looked up here; the browser only says what and how many.
    pub async fn quote(&self, settings: &Settings, cart: &Cart) -> Result<Quote, HttpError> {
        if cart.lines.is_empty() || cart.lines.len() > MOST_LINES {
            return Err(invalid("lines", "This cart is empty, or too long."));
        }
        let products = self.products().await?;
        let mut lines = Vec::new();
        let mut counts = BTreeMap::new();
        let mut rates: BTreeMap<i64, i64> = BTreeMap::new();
        for wanted in &cart.lines {
            let id = wanted.product;
            let product = products.iter().find(|p| p.id == id);
            let product = product.ok_or_else(|| {
                invalid(format!("product:{id}"), "This product is not for sale now.")
            })?;
            if !(1..=MOST_COUNT).contains(&wanted.count) {
                return Err(invalid("lines", "This number can't be ordered."));
            }
            let chosen: &Chosen = &wanted.options;
            let groups = options::read(&product.options).unwrap_or_default();
            let (names, more) = options::choose(&groups, chosen).ok_or_else(|| {
                let name = &product.name;
                invalid(format!("options:{id}"), format!("Choose again for {name}."))
            })?;
            if let Some(left) = product.stock {
                let count = counts.entry(id).or_insert(0);
                *count += wanted.count;
                if *count > left {
                    return Err(sold_out(id, &product.name, left));
                }
            }
            let each = product.price + more;
            let total = each * wanted.count;
            *rates.entry(product.vat).or_default() += total;
            lines.push(Line {
                product: id,
                name: product.name.clone(),
                options: names,
                count: wanted.count,
                each,
                total,
            });
        }
        let sum: i64 = lines.iter().map(|line| line.total).sum();

        let (discount, code, code_problem) = match cart.code.trim() {
            "" => (0, String::new(), None),
            code => match self.discount(code, sum).await? {
                Ok((discount, code)) => (discount, code, None),
                Err(why) => (0, String::new(), Some(why)),
            },
        };
        let mut amounts: Vec<(i64, i64)> = rates.into_iter().collect();
        money::take_off(discount, &mut amounts);

        let mut delivery = 0;
        if cart.delivery {
            if settings.get("handing-over") == PICKUP {
                return Err(invalid("address", "This shop doesn't deliver."));
            }
            let free = of(settings, "delivery-free");
            if free == 0 || sum - discount < free {
                delivery = of(settings, "delivery-price");
            }
            let rate = hundredths(settings.number("delivery-vat").unwrap_or_default());
            match amounts.iter_mut().find(|(r, _)| *r == rate) {
                Some((_, amount)) => *amount += delivery,
                None => amounts.push((rate, delivery)),
            }
        }
        let vat = amounts.iter().map(|(rate, amount)| Vat {
            rate: *rate as f64 / 100.0,
            amount: money::vat_in(*amount, *rate),
        });
        Ok(Quote {
            vat: vat.filter(|vat| vat.amount > 0).collect(),
            total: sum - discount + delivery,
            lines,
            sum,
            discount,
            delivery,
            code_problem,
            counts,
            code,
        })
    }

    /// The discount of a code and how it is written, or why it can't be used.
    async fn discount(
        &self,
        code: &str,
        sum: i64,
    ) -> Result<Result<(i64, String), String>, HttpError> {
        let sql = "SELECT * FROM shop_codes WHERE code = $1";
        let found: Option<CodeRow> = self
            .db()
            .await?
            .one(sql, params![code.to_uppercase()])
            .await?;
        let found = found.filter(|c| {
            c.active
                && c.until.as_ref().is_none_or(|until| day(now()) <= *until)
                && c.most.is_none_or(|most| c.used < most)
        });
        let Some(found) = found else {
            return Ok(Err("This code can't be used (any more).".to_string()));
        };
        if let Some(minimum) = found.minimum.filter(|minimum| sum < *minimum) {
            let minimum = money::plain(minimum);
            return Ok(Err(format!("This code is for orders from {minimum}.")));
        }
        let percent = found.percent.unwrap_or_default();
        // Rounded to the nearest cent.
        let part = ((2 * i128::from(sum) * i128::from(percent) + 10_000) / 20_000) as i64;
        let discount = (part + found.amount.unwrap_or_default()).min(sum);
        Ok(Ok((discount, found.code)))
    }

    // --- ordering ---

    pub async fn checkout(&self, settings: &Settings, new: NewOrder) -> Result<Value, HttpError> {
        let new = tidy(new);
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if !(16..=64).contains(&new.once.len()) || !new.once.chars().all(fits) {
            return Err(invalid("once", "This must be 16 to 64 letters and digits."));
        }
        if let Some(order) = self.by("once", &new.once).await? {
            return self.placed(order).await;
        }
        let once = new.once.clone();
        match self.make(settings, new).await {
            Ok(order) => self.placed(order).await,
            // The other of two clicks was just ahead, and took the last one for example.
            Err(problem) => match self.by("once", &once).await? {
                Some(order) if order.status != "cancelled" => self.placed(order).await,
                _ => Err(problem),
            },
        }
    }

    async fn make(&self, settings: &Settings, new: NewOrder) -> Result<OrderRow, HttpError> {
        if settings.is_on("paused") {
            return Err(invalid("paused", settings.get("paused-text")));
        }
        self.complete(settings, &new)?;
        let quote = self.quote(settings, &new.cart).await?;
        if let Some(why) = &quote.code_problem {
            return Err(invalid("code", why));
        }
        let minimum = of(settings, "minimum");
        if quote.sum < minimum {
            let minimum = money::plain(minimum);
            return Err(invalid("minimum", format!("Orders start at {minimum}.")));
        }
        if quote.total != new.total {
            return Err(invalid("total", "The price has changed. Look at it again."));
        }
        let method = self.ready(settings).find(|m| m.key() == new.method);
        // Nothing to pay, for example with a gift code.
        let free = quote.total == 0;
        if method.is_none() && !free {
            return Err(invalid("method", "Choose how to pay."));
        }
        if let Some(check) = &self.check {
            check(new.clone()).await?;
        }

        let order = self.keep(settings, &new, &quote).await?;
        let start = match method {
            Some(method) if !free => self.start(settings, method, &order).await,
            _ => Ok(Start::Later),
        };
        let (status, reference, details) = match start {
            Ok(Start::Later) => ("new", None, json!({})),
            Ok(Start::Wait { details }) => ("unpaid", None, json!({ "transfer": details })),
            Ok(Start::Go { url, reference }) => ("unpaid", Some(reference), json!({ "go": url })),
            Err(why) => {
                tracing::error!("order {}: paying can't start: {why}", order.id);
                self.cancel(order.id, "Paying could not start.").await?;
                let sorry = "Paying doesn't work at the moment. Choose another way or try again.";
                return Err(invalid("method", sorry));
            }
        };
        // Only if nobody cancelled it in the meantime.
        let sql = "UPDATE shop_orders SET status = $1, reference = $2, details = $3, paid = $4 \
                   WHERE id = $5 AND status = 'unpaid'";
        let details = details.to_string();
        let values = params![status, reference, details, free, order.id];
        self.db().await?.run(sql, values).await?;
        let order = self.by_id(order.id).await?.or_404()?;
        admin().event("order.created", &order.for_events());
        Ok(order)
    }

    /// What the visitor hears about an order that is there. If it was the first of two clicks,
    /// that one may still be asking the payment service.
    async fn placed(&self, mut order: OrderRow) -> Result<Value, HttpError> {
        for _ in 0..100 {
            let details = order.details();
            if order.status != "unpaid" || details != json!({}) {
                let go = details.get("go").filter(|_| order.status == "unpaid");
                return Ok(json!({ "token": order.token, "number": order.id, "go": go }));
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            order = self.by_id(order.id).await?.or_404()?;
        }
        Err(abort(
            503,
            "This order is being made. Try again in a moment.",
        ))
    }

    /// Whether everything is filled in.
    fn complete(&self, settings: &Settings, new: &NewOrder) -> Result<(), HttpError> {
        let mut problems = hive_core::Problems::default();
        let mut say = |field: &str, problem: &str| problems.field(field, |p| p.add(problem));
        if new.name.is_empty() {
            say("name", "Fill this in.");
        }
        let email = new.email.split_once('@');
        let good = email.is_some_and(|(name, host)| {
            !name.is_empty() && host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
        });
        if !good || new.email.contains(char::is_whitespace) || new.email.matches('@').count() > 1 {
            say("email", "This is not an email address.");
        }
        let digits = new.phone.chars().filter(char::is_ascii_digit).count();
        if settings.is_on("phone-needed") && digits < 8 {
            say("phone", "Fill in a phone number.");
        }
        if new.cart.delivery && new.address.is_empty() {
            say("address", "Fill in where it has to go.");
        }
        if !new.cart.delivery && settings.get("handing-over") == DELIVERY {
            say("address", "This shop only delivers.");
        }
        problems.into_result()
    }

    /// Save the order, and take what was ordered out of the stock: both or neither.
    async fn keep(
        &self,
        settings: &Settings,
        new: &NewOrder,
        quote: &Quote,
    ) -> Result<OrderRow, HttpError> {
        #[derive(Serialize)]
        struct Row<'a> {
            token: String,
            once: &'a str,
            created: i64,
            status: &'a str,
            paid: bool,
            method: &'a str,
            asked: i64,
            details: &'a str,
            name: &'a str,
            email: &'a str,
            phone: &'a str,
            address: &'a str,
            note: &'a str,
            wanted: &'a str,
            code: &'a str,
            lines: String,
            sum: i64,
            discount: i64,
            delivery: i64,
            total: i64,
            vat: String,
            currency: &'a str,
            remark: &'a str,
        }
        let half = || uuid::Uuid::new_v4().simple().to_string();
        let row = Row {
            token: half() + &half(),
            once: &new.once,
            created: now(),
            status: "unpaid",
            paid: false,
            method: if quote.total == 0 { "" } else { &new.method },
            asked: 0,
            details: "{}",
            name: &new.name,
            email: &new.email,
            phone: &new.phone,
            address: if new.cart.delivery { &new.address } else { "" },
            note: &new.note,
            wanted: &new.wanted,
            code: &quote.code,
            lines: json!(quote.lines).to_string(),
            sum: quote.sum,
            discount: quote.discount,
            delivery: quote.delivery,
            total: quote.total,
            vat: json!(quote.vat).to_string(),
            currency: currency(settings),
            remark: "",
        };
        let db = self.db().await?;
        let tx = db.begin().await?;
        let order: OrderRow = tx.insert("shop_orders", &row).await?;
        for (id, count) in &quote.counts {
            let sql = "UPDATE shop_products SET stock = stock - $1 WHERE id = $2 AND stock >= $1";
            if tx.run(sql, params![*count, *id]).await? == 0 {
                let line = quote.lines.iter().find(|line| line.product == *id);
                let name = line.map(|line| line.name.as_str()).unwrap_or_default();
                return Err(sold_out(*id, name, 0));
            }
        }
        if !quote.code.is_empty() {
            let sql = "UPDATE shop_codes SET used = used + 1 \
                       WHERE code = $1 AND (most IS NULL OR used < most)";
            if tx.run(sql, params![&quote.code]).await? == 0 {
                return Err(invalid("code", "This code can't be used any more."));
            }
        }
        tx.commit().await?;
        Ok(order)
    }

    async fn start(
        &self,
        settings: &Settings,
        method: &dyn PayMethod,
        order: &OrderRow,
    ) -> Result<Start, String> {
        let site = settings.get("site").trim_end_matches('/');
        let page = settings.get("order-page");
        let back = format!("{site}{page}?order={}", order.token);
        let notify = format!("{site}/_p/shop/pay/{}", method.key());
        let bill = Bill {
            settings,
            web: &self.web,
            number: order.id,
            total: order.total,
            currency: &order.currency,
            email: &order.email,
            back: &back,
            once: &order.token,
            notify: &notify,
        };
        method.start(&bill).await
    }

    // --- afterwards ---

    /// `column` is written in the code, never something a visitor sent.
    async fn by(&self, column: &'static str, value: &str) -> Result<Option<OrderRow>, HttpError> {
        let sql = format!("SELECT * FROM shop_orders WHERE {column} = $1");
        Ok(self.db().await?.one(&sql, params![value]).await?)
    }

    pub async fn by_id(&self, id: i64) -> Result<Option<OrderRow>, HttpError> {
        let sql = "SELECT * FROM shop_orders WHERE id = $1";
        Ok(self.db().await?.one(sql, params![id]).await?)
    }

    /// The order of a visitor, who has its secret address.
    pub async fn order(&self, settings: &Settings, token: &str) -> Result<Value, HttpError> {
        let mut order = self.by("token", token).await?.or_404()?;
        if order.status == "unpaid" && order.reference.is_some() {
            // One of all who ask at the same moment.
            let sql = "UPDATE shop_orders SET asked = $1 WHERE id = $2 AND asked < $3";
            let values = params![now(), order.id, now() - ASK_AGAIN];
            if self.db().await?.run(sql, values).await? > 0 {
                if let Err(why) = self.look(settings, &order).await {
                    // They can still see their order.
                    tracing::warn!("order {}: {}", order.id, why.message);
                }
                order = self.by("token", token).await?.or_404()?;
            }
        }
        Ok(order.for_visitor())
    }

    /// A payment service says that something changed. It doesn't matter who says so.
    pub async fn told(
        &self,
        settings: &Settings,
        method: &str,
        message: &str,
    ) -> Result<(), HttpError> {
        let Some(service) = self.methods.iter().find(|m| m.key() == method) else {
            return Ok(());
        };
        let Some(reference) = service.about(message) else {
            return Ok(());
        };
        match self.by("reference", &reference).await? {
            Some(order) if order.method == method => self.look(settings, &order).await,
            _ => Ok(()),
        }
    }

    /// Ask the payment service how it is with an order, and do what follows from it.
    async fn look(&self, settings: &Settings, order: &OrderRow) -> Result<(), HttpError> {
        let method = self.methods.iter().find(|m| m.key() == order.method);
        let (Some(method), Some(reference)) = (method, &order.reference) else {
            return Ok(());
        };
        if order.paid {
            return Ok(());
        }
        let state = method.state(settings, &self.web, reference).await;
        let state = state.map_err(|why| HttpError::internal(format!("{}: {why}", order.method)))?;
        let age = now() - order.created;
        match state {
            PayState::Paid(amount, currency) => {
                if (amount, currency.as_str()) == (order.total, order.currency.as_str()) {
                    return self.pay(order.id).await;
                }
                let text = format!("{} {currency} was paid instead.", money::plain(amount));
                tracing::error!("order {}: {text}", order.id);
                self.remark(order.id, &text).await
            }
            PayState::Failed => {
                self.cancel(order.id, "The payment did not go through.")
                    .await?;
                Ok(())
            }
            PayState::Open if age > DAY => {
                self.cancel(order.id, "Not paid within a day.").await?;
                Ok(())
            }
            PayState::Open | PayState::Pending => Ok(()),
        }
    }

    async fn remark(&self, id: i64, text: &str) -> Result<(), HttpError> {
        let sql = "UPDATE shop_orders SET remark = $1 WHERE id = $2 AND remark <> $1";
        self.db().await?.run(sql, params![text, id]).await?;
        Ok(())
    }

    /// It is paid: the shop can start. Whoever says so and however often, this happens once.
    pub async fn pay(&self, id: i64) -> Result<(), HttpError> {
        let tx = self.db().await?.begin().await?;
        let sql = "UPDATE shop_orders SET paid = $1 WHERE id = $2 AND paid = $3";
        if tx.run(sql, params![true, id, false]).await? == 0 {
            return Ok(());
        }
        let sql = "SELECT * FROM shop_orders WHERE id = $1";
        let order: OrderRow = tx.one(sql, params![id]).await?.or_404()?;
        if order.status == "cancelled" {
            // The money came after we gave up. It is a real order, so it opens again.
            move_stock(&tx, &order, -1).await?;
            let text = "Paid after it was cancelled: look at the stock.";
            let sql = "UPDATE shop_orders SET remark = $1 WHERE id = $2";
            tx.run(sql, params![text, id]).await?;
        }
        if ["cancelled", "unpaid"].contains(&order.status.as_str()) {
            let sql = "UPDATE shop_orders SET status = 'new' WHERE id = $1";
            tx.run(sql, params![id]).await?;
        }
        tx.commit().await?;
        let order = self.by_id(id).await?.or_404()?;
        admin().event("order.paid", &order.for_events());
        Ok(())
    }

    /// Cancel an order and put what was ordered back in the stock, once. An order that got paid in
    /// the meantime stays; someone in the panel can still cancel it.
    pub async fn cancel(&self, id: i64, why: &str) -> Result<bool, HttpError> {
        self.cancel_if(id, why, false).await
    }

    /// Also when it is paid or being made.
    pub async fn cancel_anyway(&self, id: i64) -> Result<bool, HttpError> {
        self.cancel_if(id, "", true).await
    }

    async fn cancel_if(&self, id: i64, why: &str, anyway: bool) -> Result<bool, HttpError> {
        let tx = self.db().await?.begin().await?;
        let sql = "UPDATE shop_orders SET status = 'cancelled', \
                   remark = CASE WHEN remark = '' THEN $1 ELSE remark END \
                   WHERE id = $2 AND status <> 'cancelled' AND (status = 'unpaid' OR $3)";
        if tx.run(sql, params![why, id, anyway]).await? == 0 {
            return Ok(false);
        }
        let sql = "SELECT * FROM shop_orders WHERE id = $1";
        let order: OrderRow = tx.one(sql, params![id]).await?.or_404()?;
        move_stock(&tx, &order, 1).await?;
        tx.commit().await?;
        admin().event("order.cancelled", &order.for_events());
        Ok(true)
    }

    /// Look at the payments that nobody told us about, and give up on orders that stay unpaid.
    pub async fn tidy(&self, settings: &Settings) -> Result<String, HttpError> {
        let sql = "SELECT * FROM shop_orders WHERE status = 'unpaid' AND created < $1 \
                   ORDER BY asked, id LIMIT 200";
        let db = self.db().await?;
        let waiting: Vec<OrderRow> = db.all(sql, params![now() - 5 * MINUTE]).await?;
        let days = settings.number("bank-days").unwrap_or(14.0) as i64;
        let (mut failed, mut why) = (0, String::new());
        for order in &waiting {
            let age = now() - order.created;
            let is_wait = order.details().get("transfer").is_some();
            let done = match order.reference {
                Some(_) => {
                    let sql = "UPDATE shop_orders SET asked = $1 WHERE id = $2";
                    db.run(sql, params![now(), order.id]).await?;
                    self.look(settings, order).await
                }
                None if is_wait && age < days * DAY => Ok(()),
                None if is_wait => self.cancel(order.id, "Not paid in time.").await.map(drop),
                // The server stopped before the visitor could go and pay.
                None => self
                    .cancel(order.id, "Paying never started.")
                    .await
                    .map(drop),
            };
            if let Err(problem) = done {
                failed += 1;
                why = problem.to_string();
            }
        }
        match failed {
            0 => Ok(format!("{} unpaid orders looked at.", waiting.len())),
            _ => Err(HttpError::internal(format!("{failed} payments: {why}"))),
        }
    }
}

/// Put what was ordered back (1) or take it out again (-1), and the same for the code.
async fn move_stock(tx: &Tx, order: &OrderRow, way: i64) -> Result<(), HttpError> {
    let mut counts: BTreeMap<i64, i64> = BTreeMap::new();
    for line in order.lines() {
        *counts.entry(line.product).or_default() += line.count;
    }
    for (id, count) in counts {
        // Never below 0, and nothing for a product without a stock.
        let sql = "UPDATE shop_products SET stock = CASE WHEN stock + $1 < 0 THEN 0 \
                   ELSE stock + $1 END WHERE id = $2 AND stock IS NOT NULL";
        tx.run(sql, params![way * count, id]).await?;
    }
    if !order.code.is_empty() {
        let sql = "UPDATE shop_codes SET used = used - $1 WHERE code = $2 AND used >= $1";
        tx.run(sql, params![way, &order.code]).await?;
    }
    Ok(())
}

fn sold_out(id: i64, name: &str, left: i64) -> HttpError {
    let text = match left {
        ..=0 => format!("{name} is sold out."),
        left => format!("Only {left} left of {name}."),
    };
    invalid(format!("stock:{id}"), text)
}

/// Without spaces around it, without odd characters, and not longer than fits.
fn tidy(mut new: NewOrder) -> NewOrder {
    let cut = |text: &mut String, most: usize| {
        let clean = text.trim().chars();
        *text = clean
            .filter(|c| !c.is_control() || *c == '\n')
            .take(most)
            .collect();
    };
    cut(&mut new.name, 100);
    cut(&mut new.email, 200);
    cut(&mut new.phone, 40);
    cut(&mut new.address, 300);
    cut(&mut new.note, 1000);
    cut(&mut new.wanted, 60);
    new
}

pub(crate) const PICKUP: &str = "Pickup";
pub(crate) const DELIVERY: &str = "Delivery";
pub(crate) const BOTH: &str = "Pickup or delivery";

/// An amount from the settings, in cents.
fn of(settings: &Settings, key: &str) -> i64 {
    let amount = settings.number(key).unwrap_or_default();
    money::cents(amount, key).unwrap_or_default()
}

pub(crate) fn hundredths(percent: f64) -> i64 {
    (percent * 100.0).round() as i64
}

fn currency(settings: &Settings) -> &str {
    match settings.get("currency") {
        "" => "EUR",
        currency => currency,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_798_545_600_000), "2026-12-29");
        assert_eq!(day(1_709_164_800_000), "2024-02-29");
        assert_eq!(day(1_709_251_200_000), "2024-03-01");
        assert_eq!(day(4_102_444_799_999), "2099-12-31");
    }
}
