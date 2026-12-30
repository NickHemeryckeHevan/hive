//! What the shop adds to the panel: products, orders and discount codes.

use std::sync::Arc;

use hive_admin::{AdminStore, ComesBack, ListQuery, Page, admin};
use hive_core::{HttpError, OrAbort, abort};
use hive_db::{Param, params};
use serde::{Deserialize, Serialize};

use crate::money::{amount, cents, plain};
use crate::options;
use crate::shop::{CodeRow, OrderRow, ProductRow, Shop, day, hundredths};

/// Something to sell. Amounts include VAT.
#[derive(Debug, Clone, Default, Serialize, Deserialize, hive_macros::AdminModel)]
#[admin(name = "Product", icon = "box", group = "Shop")]
#[serde(default)]
pub struct Product {
    pub id: i64,
    #[admin(title)]
    pub name: String,
    #[admin(optional, help = "Products of one group stand together.")]
    pub group: String,
    #[admin(help = "With VAT.")]
    pub price: f64,
    #[admin(label = "VAT in %")]
    pub vat: f64,
    #[admin(help = "How many are left. Empty: it never runs out.")]
    pub stock: Option<i64>,
    #[admin(
        long,
        optional,
        help = "What people choose, one per line. “Size: Small, Large +1.50” is a choice they \
                must make, “Sauce?: Ketchup, Mustard +0.50” may stay empty, and of “Extra*: \
                Onions +0.50, Cheese +1” they take as many as they like."
    )]
    pub options: String,
    #[admin(long, optional, label = "Description")]
    pub about: String,
    #[admin(optional, help = "The address of a picture.")]
    pub image: String,
    #[admin(help = "Low numbers come first.")]
    pub place: i64,
    pub for_sale: bool,
}

/// A code that gives a discount.
#[derive(Debug, Clone, Default, Serialize, Deserialize, hive_macros::AdminModel)]
#[admin(name = "Discount code", icon = "tag", group = "Shop")]
#[serde(default)]
pub(crate) struct Code {
    #[admin(id, manual, title, help = "Capitals make no difference for visitors.")]
    code: String,
    #[admin(label = "Discount in %")]
    percent: Option<f64>,
    #[admin(label = "Discount as an amount")]
    amount: Option<f64>,
    #[admin(label = "Only for orders from")]
    minimum: Option<f64>,
    #[admin(date, label = "Last day")]
    until: Option<String>,
    #[admin(
        label = "How many times",
        help = "For everyone together. Empty: no limit."
    )]
    most: Option<i64>,
    #[admin(readonly, label = "Times used")]
    used: i64,
    active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, hive_macros::AdminModel)]
#[admin(
    name = "Order",
    icon = "cart",
    group = "Shop",
    no_add,
    waiting("status", "new")
)]
#[serde(default)]
pub(crate) struct Order {
    #[admin(label = "Number")]
    id: i64,
    #[admin(title, readonly)]
    name: String,
    #[admin(readonly, datetime, label = "Placed (UTC)")]
    created: String,
    #[admin(readonly)]
    wanted: String,
    #[admin(choices("unpaid", "new", "busy", "ready", "done", "cancelled"))]
    status: String,
    paid: bool,
    #[admin(readonly)]
    total: String,
    #[admin(readonly)]
    method: String,
    #[admin(readonly, long, label = "What")]
    lines: String,
    #[admin(readonly, long)]
    note: String,
    #[admin(readonly)]
    email: String,
    #[admin(readonly)]
    phone: String,
    #[admin(readonly, long)]
    address: String,
    #[admin(readonly, long, label = "Amounts")]
    sums: String,
    #[admin(long, optional, help = "Only seen in the panel.")]
    remark: String,
}

/// One of the three, in the same shop.
pub(crate) struct Shelf(pub Arc<Shop>);

fn number(id: &str) -> i64 {
    // Nothing has this id.
    id.parse().unwrap_or(-1)
}

// --- products ---

impl TryFrom<Product> for ProductRow {
    type Error = HttpError;

    fn try_from(p: Product) -> Result<Self, HttpError> {
        if p.name.trim().is_empty() {
            return Err(abort(400, "Give the product a name."));
        }
        options::read(&p.options).map_err(|why| abort(400, why))?;
        if !(0.0..=100.0).contains(&p.vat) {
            return Err(abort(400, "VAT is a percentage from 0 to 100."));
        }
        if p.stock.is_some_and(|stock| stock < 0) {
            return Err(abort(400, "There can't be less than 0 in stock."));
        }
        let image = p.image.trim();
        if !image.is_empty() && !image.starts_with("https://") && !image.starts_with('/') {
            return Err(abort(400, "A picture starts with https:// or /."));
        }
        Ok(Self {
            id: p.id,
            name: p.name.trim().to_string(),
            group: p.group.trim().to_string(),
            about: p.about,
            image: image.to_string(),
            price: cents(p.price, "Price")?,
            vat: hundredths(p.vat),
            stock: p.stock,
            options: p.options,
            place: p.place,
            for_sale: p.for_sale,
        })
    }
}

impl From<ProductRow> for Product {
    fn from(p: ProductRow) -> Self {
        Self {
            id: p.id,
            name: p.name,
            group: p.group,
            price: amount(p.price),
            vat: amount(p.vat),
            stock: p.stock,
            options: p.options,
            about: p.about,
            image: p.image,
            place: p.place,
            for_sale: p.for_sale,
        }
    }
}

/// A row that keeps its number instead of getting a new one.
#[derive(Serialize)]
struct WithId {
    id: i64,
    #[serde(flatten)]
    row: ProductRow,
}

impl AdminStore<Product> for Shelf {
    async fn all(&self) -> Result<Vec<Product>, HttpError> {
        let sql = "SELECT * FROM shop_products ORDER BY place, id";
        let rows: Vec<ProductRow> = self.0.db().await?.all(sql, params![]).await?;
        Ok(rows.into_iter().map(Product::from).collect())
    }

    async fn get(&self, id: &str) -> Result<Option<Product>, HttpError> {
        let sql = "SELECT * FROM shop_products WHERE id = $1";
        let db = self.0.db().await?;
        let row: Option<ProductRow> = db.one(sql, params![number(id)]).await?;
        Ok(row.map(Product::from))
    }

    async fn create(&self, item: Product) -> Result<(), HttpError> {
        self.add(item).await.map(drop)
    }

    async fn add(&self, item: Product) -> Result<Option<String>, HttpError> {
        let row = ProductRow::try_from(item)?;
        let db = self.0.db().await?;
        let new: ProductRow = db.insert("shop_products", &row).await?;
        Ok(Some(new.id.to_string()))
    }

    /// With the number it had, so carts and links find it again.
    fn comes_back(&self) -> ComesBack {
        ComesBack::Same
    }

    async fn put_back(&self, item: Product) -> Result<(), HttpError> {
        let row = ProductRow::try_from(item)?;
        let with_id = WithId { id: row.id, row };
        let db = self.0.db().await?;
        match db.insert::<ProductRow>("shop_products", &with_id).await {
            Err(problem) if problem.is_duplicate() => {
                Err(abort(400, "This product is here already."))
            }
            other => Ok(other.map(drop)?),
        }
    }

    async fn update(&self, id: &str, item: Product) -> Result<(), HttpError> {
        let row = ProductRow::try_from(item)?;
        let db = self.0.db().await?;
        let changed: Option<ProductRow> = db.update("shop_products", number(id), &row).await?;
        changed.or_404().map(drop)
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        // Orders keep the name and the price themselves.
        let sql = "DELETE FROM shop_products WHERE id = $1";
        self.0.db().await?.run(sql, params![number(id)]).await?;
        Ok(())
    }

    async fn waiting(&self) -> Result<Option<usize>, HttpError> {
        let sql = "SELECT COUNT(*) FROM shop_products WHERE stock = 0 AND for_sale = $1";
        let sold_out: i64 = self.0.db().await?.value(sql, params![true]).await?;
        Ok(Some(sold_out as usize))
    }
}

// --- discount codes ---

impl TryFrom<Code> for CodeRow {
    type Error = HttpError;

    fn try_from(c: Code) -> Result<Self, HttpError> {
        let code = c.code.trim().to_uppercase();
        if code.is_empty() || code.len() > 40 || code.contains(char::is_whitespace) {
            return Err(abort(400, "A code is one word of at most 40 letters."));
        }
        let some = |value: Option<f64>| value.filter(|value| *value != 0.0);
        let percent = some(c.percent);
        if percent.is_some_and(|percent| !(0.0..=100.0).contains(&percent)) {
            return Err(abort(400, "A discount is from 0 to 100%."));
        }
        let money = |value: Option<f64>, what: &str| {
            some(value).map(|value| cents(value, what)).transpose()
        };
        let amount = money(c.amount, "Discount")?;
        if percent.is_some() == amount.is_some() {
            return Err(abort(
                400,
                "Fill in a percentage or an amount: one of the two.",
            ));
        }
        Ok(Self {
            code,
            percent: percent.map(hundredths),
            amount,
            minimum: money(c.minimum, "Only for orders from")?,
            until: c.until.filter(|until| !until.is_empty()),
            most: c.most,
            used: c.used,
            active: c.active,
        })
    }
}

impl From<CodeRow> for Code {
    fn from(c: CodeRow) -> Self {
        Self {
            code: c.code,
            percent: c.percent.map(amount),
            amount: c.amount.map(amount),
            minimum: c.minimum.map(amount),
            until: c.until,
            most: c.most,
            used: c.used,
            active: c.active,
        }
    }
}

impl AdminStore<Code> for Shelf {
    async fn all(&self) -> Result<Vec<Code>, HttpError> {
        let sql = "SELECT * FROM shop_codes ORDER BY code";
        let rows: Vec<CodeRow> = self.0.db().await?.all(sql, params![]).await?;
        Ok(rows.into_iter().map(Code::from).collect())
    }

    async fn get(&self, id: &str) -> Result<Option<Code>, HttpError> {
        let sql = "SELECT * FROM shop_codes WHERE code = $1";
        let row: Option<CodeRow> = self.0.db().await?.one(sql, params![id]).await?;
        Ok(row.map(Code::from))
    }

    async fn create(&self, item: Code) -> Result<(), HttpError> {
        self.put_back(Code { used: 0, ..item }).await
    }

    fn comes_back(&self) -> ComesBack {
        ComesBack::Same
    }

    /// It was used as often as before.
    async fn put_back(&self, item: Code) -> Result<(), HttpError> {
        let row = CodeRow::try_from(item)?;
        let db = self.0.db().await?;
        match db.insert::<CodeRow>("shop_codes", &row).await {
            Err(problem) if problem.is_duplicate() => Err(abort(400, "This code exists already.")),
            other => Ok(other.map(drop)?),
        }
    }

    async fn update(&self, id: &str, item: Code) -> Result<(), HttpError> {
        let row = CodeRow::try_from(item)?;
        // Not `used`: someone may be ordering with it right now.
        let sql = "UPDATE shop_codes SET percent = $1, amount = $2, minimum = $3, until = $4, \
                   most = $5, active = $6 WHERE code = $7";
        let values = params![
            row.percent,
            row.amount,
            row.minimum,
            row.until,
            row.most,
            row.active,
            id
        ];
        self.0.db().await?.run(sql, values).await?;
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let sql = "DELETE FROM shop_codes WHERE code = $1";
        self.0.db().await?.run(sql, params![id]).await?;
        Ok(())
    }
}

// --- orders ---

impl From<OrderRow> for Order {
    fn from(o: OrderRow) -> Self {
        let lines = o.lines().into_iter().map(|line| {
            let options = match line.options.is_empty() {
                true => String::new(),
                false => format!(" ({})", line.options.join(", ")),
            };
            let total = plain(line.total);
            format!("{} × {}{options}: {total}", line.count, line.name)
        });
        let mut sums = Vec::new();
        if o.discount > 0 {
            sums.push(format!("Discount {}: -{}", o.code, plain(o.discount)));
        }
        if o.delivery > 0 {
            sums.push(format!("Delivery: {}", plain(o.delivery)));
        }
        sums.push(format!("Total: {} {}", plain(o.total), o.currency));
        for vat in o.vat() {
            sums.push(format!(
                "VAT {}%, included: {}",
                vat.rate,
                plain(vat.amount)
            ));
        }
        let seconds = o.created.rem_euclid(86_400_000) / 1000;
        let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        Self {
            id: o.id,
            created: format!("{}T{h:02}:{m:02}:{s:02}", day(o.created)),
            total: format!("{} {}", plain(o.total), o.currency),
            lines: lines.collect::<Vec<_>>().join("\n"),
            sums: sums.join("\n"),
            name: o.name,
            wanted: o.wanted,
            status: o.status,
            paid: o.paid,
            method: o.method,
            note: o.note,
            email: o.email,
            phone: o.phone,
            address: o.address,
            remark: o.remark,
        }
    }
}

impl AdminStore<Order> for Shelf {
    async fn all(&self) -> Result<Vec<Order>, HttpError> {
        let sql = "SELECT * FROM shop_orders ORDER BY id DESC";
        let rows: Vec<OrderRow> = self.0.db().await?.all(sql, params![]).await?;
        Ok(rows.into_iter().map(Order::from).collect())
    }

    async fn list(&self, query: &ListQuery) -> Result<Page<Order>, HttpError> {
        let db = self.0.db().await?;
        let mut only = vec!["1 = 1".to_string()];
        let mut values: Vec<Param> = Vec::new();
        let words = query
            .search
            .iter()
            .flat_map(|search| search.split_whitespace());
        for word in words {
            let word = word.to_lowercase().replace(['\\', '%', '_'], "");
            values.push(format!("%{word}%").into());
            let at = values.len();
            only.push(format!(
                "(LOWER(name) LIKE ${at} OR LOWER(email) LIKE ${at} OR phone LIKE ${at} \
                 OR LOWER(wanted) LIKE ${at} OR CAST(id AS TEXT) LIKE ${at})"
            ));
        }
        for (name, value) in &query.filters {
            match name.as_str() {
                "paid" => values.push((value == "true").into()),
                "status" | "method" => values.push(value.as_str().into()),
                _ => return Err(abort(400, "Orders can't be filtered on this.")),
            }
            only.push(format!("{name} = ${}", values.len()));
        }
        let sort = match &query.sort {
            // Those that are made from more than one column.
            Some((name, _)) if ["lines", "sums"].contains(&name.as_str()) => "id DESC".to_string(),
            Some((name, true)) => format!("{name} DESC, id DESC"),
            Some((name, false)) => format!("{name}, id"),
            None => "id DESC".to_string(),
        };
        let only = only.join(" AND ");
        let sql = format!("SELECT COUNT(*) FROM shop_orders WHERE {only}");
        let total: i64 = db.value(&sql, values.clone()).await?;
        let (most, skip) = (query.per_page, query.offset());
        let sql = format!(
            "SELECT * FROM shop_orders WHERE {only} ORDER BY {sort} LIMIT {most} OFFSET {skip}"
        );
        let rows: Vec<OrderRow> = db.all(&sql, values).await?;
        Ok(Page {
            items: rows.into_iter().map(Order::from).collect(),
            total: total as usize,
        })
    }

    async fn get(&self, id: &str) -> Result<Option<Order>, HttpError> {
        Ok(self.0.by_id(number(id)).await?.map(Order::from))
    }

    async fn create(&self, _item: Order) -> Result<(), HttpError> {
        Err(abort(400, "Orders are made on the site."))
    }

    async fn update(&self, id: &str, item: Order) -> Result<(), HttpError> {
        let id = number(id);
        let before = self.0.by_id(id).await?.or_404()?;
        let moved = item.status != before.status;
        if moved && before.status == "cancelled" {
            return Err(abort(
                400,
                "This order is cancelled. It has to be placed again.",
            ));
        }
        if moved && item.status == "unpaid" {
            return Err(abort(400, "This order is past waiting for a payment."));
        }
        if before.paid && !item.paid {
            let why = "What is paid stays paid. Give the money back and write it in the remark.";
            return Err(abort(400, why));
        }
        if item.paid && !before.paid {
            if before.status == "cancelled" {
                return Err(abort(400, "This order is cancelled."));
            }
            self.0.pay(id).await?;
        }
        if moved && item.status == "cancelled" {
            self.0.cancel_anyway(id).await?;
        } else if moved {
            // Not if it was cancelled just now, by the payment service.
            let sql = "UPDATE shop_orders SET status = $1 WHERE id = $2 AND status <> 'cancelled'";
            let db = self.0.db().await?;
            if db.run(sql, params![&item.status, id]).await? == 0 {
                return Err(abort(400, "This order was cancelled in the meantime."));
            }
        }
        let sql = "UPDATE shop_orders SET remark = $1 WHERE id = $2";
        let db = self.0.db().await?;
        db.run(sql, params![item.remark, id]).await?;
        if moved && item.status != "cancelled" {
            let after = self.0.by_id(id).await?.or_404()?;
            admin().event("order.moved", &after.for_events());
        }
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<(), HttpError> {
        let sql = "DELETE FROM shop_orders WHERE id = $1 AND status IN ('done', 'cancelled')";
        match self.0.db().await?.run(sql, params![number(id)]).await? {
            0 => Err(abort(
                400,
                "Only an order that is done or cancelled can go.",
            )),
            _ => Ok(()),
        }
    }

    async fn waiting(&self) -> Result<Option<usize>, HttpError> {
        let sql = "SELECT COUNT(*) FROM shop_orders WHERE status = 'new'";
        let new: i64 = self.0.db().await?.value(sql, params![]).await?;
        Ok(Some(new as usize))
    }
}
