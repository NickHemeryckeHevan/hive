# Hexashop

A small shop in the admin panel of a Hive app: products with choices, orders, stock, VAT, discount codes,
picking up or delivery, and payments. It is a plugin, so people switch it on and set it up in the panel. Your own
frontend draws the shop.

It stays small on purpose. It has no subscriptions, bookings, invoices or accounts for customers.

## Start

```toml
hive = { git = "https://github.com/NickHemeryckeHevan/hive", branch = "dev", features = ["shop", "sqlite"] }
```

```rust,no_run
use hive::prelude::*;

#[tokio::main]
async fn main() -> Result<(), HiveError> {
    let db = Db::from_env();
    let admin = Hexashop::new(db.clone()).panel(Admin::new());
    App::new()
        .with(db)
        .with(SessionConfig::default())
        .with(admin)
        .run("127.0.0.1:5000")
        .await
}
```

It makes its own tables, which all start with `shop_`, in SQLite or Postgres. The panel gets Orders, Products and
Discount codes, and **Hexashop** among the plugins. There you fill in how people pay, and switch it on.

## Paying

| Way | Needs |
| --- | --- |
| Mollie (Bancontact, iDEAL, cards…) | an API key, and the address of your site |
| Stripe (cards, wallets…) | a secret key, and the address of your site |
| Bank transfer | an account number; you tick "Paid" in the panel |
| When people get their order | a switch |

What a payment service tells the shop is only a reason to ask the service itself, so nobody can pretend that
something was paid. An amount or currency that differs from the order doesn't count as paid. When no message
arrives, a job asks every five minutes, and an order that stays unpaid gives its stock back.

Another way to pay is a type with the trait `PayMethod`: `Hexashop::new(db).pay_with(MyBank)`.

Give money back at the payment service itself; the shop doesn't do that.

## Your own rules

```rust
use hive::hexashop::{NewOrder, Product};
use hive::prelude::*;

fn shop(db: Db) -> Hexashop {
    Hexashop::new(db)
        // What an empty shop starts with.
        .start_with([Product {
            name: "Fern".into(),
            price: 12.5,
            vat: 6.0,
            options: "Pot: Clay, Tin +2.00".into(),
            for_sale: true,
            ..Product::default()
        }])
        // Before an order is made.
        .check(|order: NewOrder| async move {
            match order.wanted.is_empty() {
                true => Err(invalid("wanted", "Choose when you come.")),
                false => Ok(()),
            }
        })
}
# shop(Db::memory());
```

The shop sends no mail. It says `order.created`, `order.paid`, `order.moved` and `order.cancelled` to the other
plugins, such as the webhook or one of your own, and those can.

## The frontend

[`web/hexashop.ts`](web/hexashop.ts) is one file without dependencies. Copy it into your project. It keeps the
cart, asks the server what it costs and places the order, and it works with any framework:

```ts
const shop = new Shop()
shop.subscribe(() => draw(shop.state))
await shop.load()
shop.add(product, { Pot: ['Tin'] })
const { token, go } = await shop.checkout({ name, email, method: 'mollie' })
location.href = go ?? `/order?order=${token}`
```

The addresses behind it. Every amount is in whole cents and includes VAT.

| Address | What |
| --- | --- |
| `GET /_p/shop/catalog` | products, ways to pay, and the rules of the shop |
| `POST /_p/shop/quote` | what a cart costs, counted by the server |
| `POST /_p/shop/checkout` | place an order; the same `once` never makes two |
| `GET /_p/shop/order?token=…` | how it is with an order, for who has its secret address |

A payment service sends people back to `/order?order=<token>`; the page is a setting.

## Good to know

- Only currencies with cents, such as EUR, USD and GBP. The names of the ways to pay are in English; draw your own by
  their `key`.
- Payment services can't reach a site on your own computer. The job then finds the payment, or opening the page of the
  order does.
- The stock in the form of a product is what it was when you opened it. Look at it again before you save it in a busy
  shop.
- Erasing a person in the panel empties the name and contact details in finished orders. The amounts stay, for your
  books.
- Check the VAT rates and what the law wants on a checkout page yourself.
