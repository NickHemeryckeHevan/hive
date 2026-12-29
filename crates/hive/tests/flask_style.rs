//! The Flask-style handler API: route values as arguments, `Reply`, `abort!`, `url_for!`,
//! request globals, self-registration and hook attributes.
//!
//! Every macro route in this test binary registers itself, so all tests share one app.

use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Note {
    text: String,
}

// --- routes ---

#[get("/users/<int:id>")]
async fn user(id: i64) -> Reply {
    if id == 0 {
        abort!(404);
    }
    if id < 0 {
        abort!(400, "id {id} is negative");
    }
    format!("user {id}")
}

#[get("/posts/<int:year>/<slug>")]
async fn post(
    year: i32,
    slug: String,
    query: Query<std::collections::HashMap<String, String>>,
) -> Reply {
    format!(
        "{year}/{slug}?{}",
        query.get("tab").cloned().unwrap_or_default()
    )
}

#[post("/notes/<int:id>")]
async fn save_note(id: u32, note: Json<Note>) -> Reply {
    (json!({ "id": id, "text": note.text }), 201)
}

#[get("/go/<where_to>")]
async fn go(where_to: String) -> Reply {
    if where_to == "home" {
        return redirect(url_for!("user", id = 7));
    }
    if where_to == "ok" {
        return Ok("plain Ok works");
    }
    if where_to == "err" {
        return Err(abort(409, "old-style Err works"));
    }
    if where_to == "nowhere" {
        return redirect(url_for!("no_such_endpoint"));
    }
    Html("<p>stay</p>")
}

#[get("/parse/<raw>")]
async fn parse(raw: String) -> Reply {
    let n: i64 = raw.parse()?; // any error works with `?` → 500
    n.to_string()
}

#[get("/nothing")]
async fn nothing() -> Reply {}

#[get("/whoami")]
async fn whoami() -> Reply {
    let req = request();
    json!({
        "agent": req.header("user-agent"),
        "q": req.arg("q"),
        "tag": g().get_value("tag"),
        "endpoint": req.endpoint,
    })
}

#[get("/boom")]
async fn boom() -> Reply {
    panic!("handler bug");
}

#[get("/typed/<int:id>")]
async fn typed_still_works(Path(id): Path<i64>, url: UrlFor) -> Result<String, HttpError> {
    Ok(format!(
        "{id} {}",
        url.build("typed_still_works", &[("id", "1")])?
    ))
}

#[get("/manual")]
async fn manual() -> Reply {
    "manual"
}

#[post("/login")]
async fn login(form: Form<Note>) -> Reply {
    session().set("user", &form.text)?;
    flash!("success", "hi {}", form.text);
    flash!("plain");
    redirect(url_for!("page"))
}

#[get("/page")]
async fn page() -> Reply {
    let user: Option<String> = session().get("user");
    render_template!("page.html", user)
}

// --- blueprint ---

#[get("/items/<int:id>", blueprint = shop)]
async fn item(id: i64) -> Reply {
    if id > 100 {
        abort!(404, "no item {id}");
    }
    json!({ "item": id, "url": url_for!("shop.item", id = id) })
}

#[get("/ping", blueprint = shop.admin)]
async fn admin_ping() -> Reply {
    "pong"
}

#[errorhandler(404, blueprint = shop)]
async fn shop_404(err: HttpError) -> Reply {
    (json!({ "shop_error": err.message }), 404)
}

// --- app-wide hooks ---

#[before_request]
async fn tag() {
    g().set_str("tag", "from-before");
}

#[before_request]
async fn block() -> Option<Response> {
    request()
        .header("x-block")
        .map(|_| ("blocked", 403).into_response())
}

#[after_request]
async fn powered(resp: Response) -> Response {
    resp.header("x-powered-by", "hive")
}

#[errorhandler(418)]
async fn teapot(_err: HttpError) -> Reply {
    "short and stout"
}

#[get("/tea")]
async fn tea() -> Reply {
    abort!(418);
}

fn client() -> TestClient {
    let app = App::new()
        .with(SessionConfig::new("test-secret"))
        .with(Templates::new().add_template(
            "page.html",
            "user={{ user }};{% for f in get_flashed_messages() %}[{{ f.category }}:{{ f.message }}]{% endfor %}",
        ))
        .route(manual) // also self-registered: must not be added twice
        .register_blueprint(
            Blueprint::new("shop")
                .url_prefix("/shop")
                .register_blueprint(Blueprint::new("admin").url_prefix("/admin")),
        )
        .build()
        .expect("app builds");
    TestClient::new(app)
}

#[tokio::test]
async fn route_values_become_arguments() {
    let c = client();
    assert_eq!(c.get("/users/42").send().await.text(), "user 42");
    assert_eq!(
        c.get("/posts/2026/hello?tab=x").send().await.text(),
        "2026/hello?x"
    );

    let resp = c
        .post("/notes/5")
        .json(&Note { text: "hey".into() })
        .send()
        .await;
    resp.assert_status(201);
    let body: serde_json::Value = resp.json();
    assert_eq!(body, json!({ "id": 5, "text": "hey" }));
}

#[tokio::test]
async fn abort_macro() {
    let c = client();
    let r = c.get("/users/0").send().await;
    r.assert_status(404);
    assert!(r.text().contains("Not Found"));
    let r = c.get("/users/-3").send().await;
    r.assert_status(400);
    assert!(r.text().contains("id -3 is negative"));
}

#[tokio::test]
async fn reply_accepts_any_response_and_early_returns() {
    let c = client();
    let r = c.get("/go/home").send().await;
    r.assert_status(302);
    assert_eq!(r.header("location"), Some("/users/7"));
    assert_eq!(c.get("/go/ok").send().await.text(), "plain Ok works");
    c.get("/go/err").send().await.assert_status(409);
    assert_eq!(c.get("/go/stay").send().await.text(), "<p>stay</p>");
    c.get("/nothing").send().await.assert_status(200);
}

#[tokio::test]
async fn any_error_and_bad_url_for_become_500_without_details() {
    let c = client();
    assert_eq!(c.get("/parse/12").send().await.text(), "12");
    let r = c.get("/parse/abc").send().await;
    r.assert_status(500);
    assert!(
        !r.text().contains("invalid digit"),
        "error details must not leak"
    );
    c.get("/go/nowhere").send().await.assert_status(500);
}

#[tokio::test]
async fn request_globals() {
    let c = client();
    let r = c
        .get("/whoami?q=rust")
        .header("user-agent", "tester")
        .send()
        .await;
    let body: serde_json::Value = r.json();
    assert_eq!(body["agent"], "tester");
    assert_eq!(body["q"], "rust");
    assert_eq!(body["tag"], "from-before");
    assert_eq!(body["endpoint"], "whoami");
    assert!(try_request().is_none(), "no request outside a handler");
}

#[tokio::test]
async fn panic_becomes_500_and_server_keeps_going() {
    let c = client();
    c.get("/boom").send().await.assert_status(500);
    c.get("/users/1").send().await.assert_status(200);
}

#[tokio::test]
async fn typed_extractors_still_work() {
    let c = client();
    assert_eq!(c.get("/typed/3").send().await.text(), "3 /typed/1");
}

#[tokio::test]
async fn self_registration_with_blueprints_and_no_duplicates() {
    let c = client();
    assert_eq!(c.get("/manual").send().await.text(), "manual");
    let body: serde_json::Value = c.get("/shop/items/9").send().await.json();
    assert_eq!(body, json!({ "item": 9, "url": "/shop/items/9" }));
    assert_eq!(c.get("/shop/admin/ping").send().await.text(), "pong");

    let r = c.get("/shop/items/500").send().await;
    r.assert_status(404);
    let body: serde_json::Value = r.json();
    assert_eq!(body["shop_error"], "no item 500");

    // The blueprint's 404 page does not apply outside it.
    let r = c.get("/users/0").send().await;
    assert!(!r.text().contains("shop_error"));
}

#[tokio::test]
async fn hook_attributes() {
    let c = client();
    let r = c.get("/users/1").send().await;
    assert_eq!(r.header("x-powered-by"), Some("hive"));

    let r = c.get("/users/1").header("x-block", "1").send().await;
    r.assert_status(403);
    assert_eq!(r.text(), "blocked");

    let r = c.get("/tea").send().await;
    r.assert_status(418);
    assert_eq!(r.text(), "short and stout");
}

#[tokio::test]
async fn session_flash_and_render_template() {
    let c = client();
    c.post("/login")
        .form(&[("text", "robin")])
        .send()
        .await
        .assert_status(302);
    assert_eq!(
        c.get("/page").send().await.text(),
        "user=robin;[success:hi robin][message:plain]"
    );
    assert_eq!(c.get("/page").send().await.text(), "user=robin;");
}

#[tokio::test]
async fn manual_routes_turns_self_registration_off() {
    let app = App::new().manual_routes().route(manual).build().unwrap();
    let c = TestClient::new(app);
    c.get("/manual").send().await.assert_status(200);
    c.get("/users/1").send().await.assert_status(404);
}
