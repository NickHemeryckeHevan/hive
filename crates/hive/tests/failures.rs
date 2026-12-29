//! What visitors and the app get to see when something goes wrong.

use std::sync::atomic::{AtomicUsize, Ordering};

use hive::prelude::*;

#[get("/login")]
async fn login() -> Reply {
    session().set("user", "robin")?;
    "in"
}

#[get("/broken")]
async fn broken() -> Reply {
    render_template!("broken.html")
}

#[get("/needs-state")]
async fn needs_state(_list: State<Vec<String>>) -> Reply {}

#[get("/ping")]
async fn ping() -> Reply {
    "pong"
}

#[post("/json")]
async fn takes_json(body: Json<serde_json::Value>) -> Reply {
    body
}

#[get("/missing")]
async fn missing() -> Reply {
    let nothing: Option<String> = None;
    nothing.or_404()?
}

/// An error page that needs the session, on a URL that doesn't exist.
#[errorhandler(404)]
async fn not_found(_err: HttpError) -> Reply {
    let user = session().get_str("user").unwrap_or("stranger".into());
    if request().path() == "/bad-404-page" {
        render_template!("broken.html");
    }
    format!("nothing here, {user}")
}

#[errorhandler]
async fn any_error(err: HttpError) -> Reply {
    if request().path() == "/everything-fails" {
        panic!("the error page is broken too");
    }
    format!("any: {}", err.message)
}

#[before_request]
async fn panics_sometimes() {
    if matches!(request().path(), "/hook-panic" | "/everything-fails") {
        panic!("secret reason");
    }
}

#[after_request]
async fn after_panics_sometimes(resp: Response) -> Response {
    if request().path() == "/ping" && request().arg("after").is_some() {
        panic!("secret reason");
    }
    resp
}

static TORN_DOWN: AtomicUsize = AtomicUsize::new(0);

#[teardown_request]
async fn count(err: Option<HttpError>) {
    if request().path() == "/hook-panic" {
        assert!(err.is_some());
        TORN_DOWN.fetch_add(1, Ordering::SeqCst);
    }
}

fn app(debug: bool) -> App {
    App::new()
        .config(Config::new().set("DEBUG", debug))
        .with(SessionConfig::new("k"))
        .with(Templates::new().add_template("broken.html", "{{ a.b.c }}"))
}

#[tokio::test]
async fn error_pages_can_use_the_session() {
    let c = TestClient::from_app(app(false));
    let r = c.get("/nope").send().await;
    r.assert_status(404);
    assert_eq!(r.text(), "nothing here, stranger");
    c.get("/login").send().await.assert_status(200);
    assert_eq!(
        c.get("/nope").send().await.text(),
        "nothing here, robin",
        "before hooks run for unknown URLs too"
    );
    c.get("/missing").send().await.assert_status(404);
}

#[tokio::test]
async fn panics_in_hooks_and_error_pages_are_caught() {
    let c = TestClient::from_app(app(false));
    for path in ["/hook-panic", "/ping?after=1"] {
        let r = c.get(path).send().await;
        r.assert_status(500);
        assert_eq!(r.text(), "any: Internal Server Error", "{path}");
    }
    assert_eq!(TORN_DOWN.load(Ordering::SeqCst), 1);

    let r = c.get("/everything-fails").send().await;
    r.assert_status(500);
    assert!(r.text().contains("Internal Server Error"), "{}", r.text());

    // The 404 page fails, so the page for other errors takes over.
    let r = c.get("/bad-404-page").send().await;
    r.assert_status(500);
    assert_eq!(r.text(), "any: Internal Server Error");
}

#[tokio::test]
async fn details_are_only_for_the_log_and_debug() {
    let quiet =
        |app: App| TestClient::from_app(app.manual_routes().route(broken).route(needs_state));
    for path in ["/broken", "/needs-state"] {
        let r = quiet(app(false)).get(path).send().await;
        r.assert_status(500);
        assert_eq!(
            r.json::<serde_json::Value>(),
            json!({ "error": "Internal Server Error", "status": 500 })
        );
        let r = quiet(app(true)).get(path).send().await;
        let detail = r.json::<serde_json::Value>()["detail"].to_string();
        assert!(
            detail.contains("broken.html") || detail.contains("missing application state"),
            "{detail}"
        );
    }

    // Browsers get a page.
    let r = quiet(app(true))
        .get("/broken")
        .header("accept", "text/html,*/*")
        .send()
        .await;
    assert!(r.text().contains("<h1>500 Internal Server Error</h1>"));
    assert!(r.text().contains("<pre>template"));
}

#[tokio::test]
async fn json_must_say_it_is_json() {
    let c = TestClient::from_app(app(false));
    c.post("/json")
        .json(&json!({"a": 1}))
        .send()
        .await
        .assert_status(200);
    c.post("/json")
        .header("content-type", "text/plain")
        .body("{}")
        .send()
        .await
        .assert_status(415);
}
