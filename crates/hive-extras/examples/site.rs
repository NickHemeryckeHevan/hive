//! A site with forms, SEO and backups in its panel.
//!
//! `HIVE_ADMIN_PASSWORD=leaf cargo run -p hive-extras --example site`, and switch the plugins on at
//! http://127.0.0.1:5000/admin/. The form is on `/` as it is designed in the panel, and on `/own`
//! in a layout of its own.

use hive::hive_extras::{Backup, Form, Forms, Seo, SitePage};
use hive::prelude::*;

const PAGE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Plant shop</title>
<meta name="viewport" content="width=device-width">
<style>body { font: 1rem/1.5 system-ui; max-width: 40rem; margin: 2rem auto; padding: 0 1rem }</style>
<script type="module" src="/_p/form/form.js"></script></head>
<body><h1>Plant shop</h1><p><a href="/care">How to care for a fern</a></p>
<form data-hive="contact"></form></body></html>"#;

/// The form is only a container here: the layout, the input and the button are this page's own.
const OWN: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Ask us</title>
<meta name="viewport" content="width=device-width"><style>
body { font: 1rem/1.5 system-ui; max-width: 50rem; margin: 2rem auto; padding: 0 1rem }
.split { display: grid; grid-template-columns: repeat(auto-fit, minmax(15rem, 1fr)); gap: 2rem }
.mine { width: 100%; box-sizing: border-box; padding: 1rem; font: inherit; border: 3px double #7a3cc2 }
.go { padding: 1rem 3rem; font: inherit; color: #fff; background: #7a3cc2; border: 0; margin-top: 1rem }
.wrong { color: #a02020; margin: 0 }
</style><script type="module" src="/_p/form/form.js"></script></head>
<body><form data-hive="contact">
  <h1>Ask us anything</h1>
  <div class="split">
    <div>
      <label>Who are you? <input name="your-name" class="mine"></label>
      <p data-problem="your-name" class="wrong"></p>
      <div data-field="email" data-input-class="mine"></div>
      <div data-field="what-is-it-about" data-look="buttons"></div>
    </div>
    <div data-rest></div>
  </div>
  <p data-said></p>
  <button class="go">Ask</button>
</form></body></html>"#;

#[get("/")]
async fn home() -> Html<&'static str> {
    Html(PAGE)
}

#[get("/own")]
async fn own() -> Html<&'static str> {
    Html(OWN)
}

#[get("/care")]
async fn care() -> Html<&'static str> {
    Html(
        "<!doctype html><title>Caring for a fern</title><h1>Caring for a fern</h1><img src=/fern.jpg>",
    )
}

#[tokio::main]
async fn main() {
    let db = Db::open("sqlite:data/site.db");
    let forms = Forms::new(db.clone()).start_with([Form {
        key: "contact".into(),
        name: "Contact".into(),
        questions: "Your name\nEmail (email)\nPhone (phone, optional)\nWhat is it about? (choice): \
                    An order, A sick plant, Something else\nWhat grows at your place (several, \
                    optional): Ferns, Moss, Ivy\nHow many plants (number, optional)\nMessage (long)\n\
                    You may use this to answer me (yes)"
            .into(),
        ..Form::default()
    }]);
    let admin = Admin::new()
        .title("Plant shop")
        .plugin(Seo::new().pages(|| async { Ok(vec![SitePage::new("/care")]) }))
        .plugin(
            Backup::new("data/backups")
                .database(db.clone())
                .files("data/admin-plugins.json"),
        );
    App::new()
        .with(db)
        .with(SessionConfig::default())
        .with(forms.panel(admin))
        .run("127.0.0.1:5000")
        .await
        .unwrap();
}
