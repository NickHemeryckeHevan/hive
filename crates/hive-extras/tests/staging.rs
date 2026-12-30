//! The staging plugin through its addresses: who gets in, what a client sends, and the board.
//! On SQLite and, with HIVE_TEST_POSTGRES, on Postgres.

mod common;

use hive::hive_extras::Staging;
use hive::prelude::*;
use serde_json::Value;

use common::{app, databases, get, run, switch_on};

const PICTURE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[get("/shop")]
async fn shop() -> Html<&'static str> {
    Html("<!doctype html><html><head><title>Shop</title></head><body>Shop</body></html>")
}

#[get("/health")]
async fn health() -> &'static str {
    "ok"
}

async fn site(db: Db) -> TestClient {
    let admin = Admin::new().plugin(Staging::new(db.clone()));
    let c = app(admin, |app| app.with(db)).await;
    let (status, said) = switch_on(&c, "staging", json!({})).await;
    assert_eq!(status, 200, "{said}");
    c
}

async fn panel(c: &TestClient, path: &str, body: Value) -> (u16, Value) {
    let path = format!("/admin/_tool/staging/{path}");
    let r = c.post(&path).json(&body).send().await;
    (r.status().as_u16(), r.json())
}

async fn all(c: &TestClient) -> Value {
    get(c, "/admin/_tool/staging/all").await.1
}

/// A link for this person: what comes after `?review=`.
async fn invite(c: &TestClient, name: &str) -> String {
    let (status, link) = panel(c, "invite", json!({ "name": name })).await;
    assert_eq!(status, 200, "{link}");
    link["token"].as_str().unwrap().to_string()
}

async fn log_in(c: &TestClient) {
    let who = json!({ "name": "rosa", "password": "good" });
    let r = c.post("/admin/api/login").json(&who).send().await;
    r.assert_status(200);
}

/// As a frontend at another address does it.
async fn send(c: &TestClient, token: &str, path: &str, body: Value) -> (u16, Value) {
    let r = c
        .post(format!("/_p/staging/{path}"))
        .header("authorization", format!("Bearer {token}"))
        .json(&body)
        .send()
        .await;
    (r.status().as_u16(), r.json())
}

#[tokio::test]
async fn only_people_with_a_link_get_in() {
    for db in databases().await {
        let c = site(db).await;
        let token = invite(&c, "Anna").await;
        let page = c.get("/shop").send().await;
        page.assert_status(200);
        assert!(page.text().contains("/_p/staging/button.js"));
        assert!(page.text().contains("noindex"));

        c.clear_cookies();
        let r = c.get("/shop").header("accept", "text/html").send().await;
        assert_eq!(r.status().as_u16(), 403);
        assert!(!r.text().contains("Shop</body>"));
        assert_eq!(c.get("/health").send().await.status().as_u16(), 200);
        // A frontend at another address can always load the button, and it says nothing.
        for path in ["button.js", "button.css"] {
            let r = c.get(format!("/_p/staging/{path}")).send().await;
            r.assert_status(200);
        }
        assert_eq!(get(&c, "/_p/staging/me").await.1["name"], Value::Null);
        let wrong = format!("/shop?review={}", "0".repeat(32));
        let r = c.get(&wrong).header("accept", "text/html").send().await;
        assert_eq!(r.status().as_u16(), 403);
        assert!(r.text().contains("doesn't work any more"));

        // The link lets them in, and is gone from the address.
        let r = c.get(format!("/shop?review={token}")).send().await;
        assert!(r.status().is_redirection());
        assert_eq!(r.header("location"), Some("/shop"));
        c.get("/shop").send().await.assert_status(200);
        let (_, me) = get(&c, "/_p/staging/me").await;
        assert_eq!(me["name"], "Anna");
        // Not to another site.
        let r = c
            .get(format!("//evil.example/?review={token}"))
            .send()
            .await;
        assert_eq!(r.header("location").unwrap_or("/"), "/");
        // And not into the panel.
        let r = c.get("/admin/_tool/staging/all").send().await;
        assert_ne!(r.status().as_u16(), 200);

        // Until someone stops the link.
        log_in(&c).await;
        let links = get(&c, "/admin/_tool/staging/links").await.1;
        let id = links["links"][0]["id"].clone();
        assert_eq!(panel(&c, "uninvite", json!({ "id": id })).await.0, 200);
        c.clear_cookies();
        let (status, _) = send(&c, &token, "comment", json!({ "text": "Hello" })).await;
        assert!([401, 403].contains(&status), "{status}");
    }
}

#[tokio::test]
async fn an_open_site_still_asks_who_comments() {
    let c = site(Db::memory()).await;
    let (status, _) = switch_on(&c, "staging", json!({ "closed": "false" })).await;
    assert_eq!(status, 200);
    c.clear_cookies();
    c.get("/shop").send().await.assert_status(200);
    assert_eq!(get(&c, "/_p/staging/me").await.1["name"], Value::Null);
    let r = c.post("/_p/staging/comment").json(&json!({ "text": "Hi" }));
    assert_eq!(r.send().await.status().as_u16(), 401);
    assert_eq!(get(&c, "/_p/staging/comments?page=/shop").await.0, 401);
}

#[tokio::test]
async fn from_a_comment_to_done() {
    for db in databases().await {
        let c = site(db).await;
        let token = invite(&c, "Anna").await;
        let comment = json!({ "text": "This button should be green", "page": "/shop", "picture": PICTURE,
            "query": "size=2", "area": { "x": 0.5, "y": 0.25, "w": 0.9, "h": 0.1 }, "element": "#buy",
            "width": 1280, "height": 720 });
        let (status, sent) = send(&c, &token, "comment", comment).await;
        assert_eq!(status, 200, "{sent}");
        let id = sent["number"].as_i64().unwrap();

        // The board has it, with what they marked.
        let board = all(&c).await;
        let one = &board["tickets"][0];
        assert_eq!(
            (&one["state"], &one["sender"], &one["who"]),
            (&json!("new"), &json!("Anna"), &json!(""))
        );
        assert_eq!(one["place"]["area"]["w"], 0.5, "it stays in the picture");
        assert_eq!(one["place"]["element"], "#buy");
        let (_, whole) = get(&c, &format!("/admin/_tool/staging/ticket?id={id}")).await;
        assert_eq!(whole["picture"], PICTURE);

        // Whoever starts, works on it, and since when.
        let (_, one) = panel(&c, "change", json!({ "id": id, "state": "doing" })).await;
        assert_eq!(one["who"], "rosa");
        let work = all(&c).await["work"].clone();
        assert_eq!(
            (&work[0]["who"], &work[0]["ended"]),
            (&json!("rosa"), &json!(0))
        );
        // Someone else takes it over: two pieces of work, and one is done.
        panel(&c, "change", json!({ "id": id, "who": "ben" })).await;
        let work = all(&c).await["work"].clone();
        assert_eq!(work.as_array().unwrap().len(), 2);
        let busy = work.as_array().unwrap().iter().filter(|w| w["ended"] == 0);
        assert_eq!(busy.map(|w| &w["who"]).collect::<Vec<_>>(), ["ben"]);

        // The client sees an answer, but no notes, and not who does it.
        let note = |text: &str, shown: bool| json!({ "id": id, "text": text, "shown": shown });
        panel(&c, "note", note("Only for us", false)).await;
        panel(&c, "note", note("Which green?", true)).await;
        let (status, _) = send(&c, &token, "answer", json!({ "number": id, "good": true })).await;
        assert_eq!(status, 409, "it isn't ready yet");
        panel(&c, "change", json!({ "id": id, "state": "check" })).await;
        let r = c
            .get("/_p/staging/comments?page=/shop")
            .header("authorization", format!("Bearer {token}"))
            .send()
            .await;
        let seen: Value = r.json();
        assert_eq!(seen["comments"][0]["state"], "check");
        assert_eq!(seen["comments"][0]["answers"][0]["text"], "Which green?");
        assert!(!r.text().contains("Only for us") && !r.text().contains("ben"));

        // It isn't good yet, and then it is.
        let not_yet = json!({ "number": id, "good": false, "text": "Too dark" });
        let (_, said) = send(&c, &token, "answer", not_yet).await;
        assert_eq!(said["state"], "new");
        assert_eq!(all(&c).await["tickets"][0]["who"], "ben", "still theirs");
        panel(&c, "change", json!({ "id": id, "state": "check" })).await;
        let (_, said) = send(&c, &token, "answer", json!({ "number": id, "good": true })).await;
        assert_eq!(said["state"], "done");
        assert!(
            all(&c).await["work"]
                .as_array()
                .unwrap()
                .iter()
                .all(|w| w["ended"] != 0)
        );
        let (_, whole) = get(&c, &format!("/admin/_tool/staging/ticket?id={id}")).await;
        let log = whole["log"].as_array().unwrap();
        assert_eq!(log.first().unwrap()["what"], "made");
        assert_eq!(log.last().unwrap()["who"], "Anna");

        // What is done stays as long as people chose.
        let (_, said) = run(&c, "staging", "old").await;
        assert!(said.to_string().contains("0 old tickets"), "{said}");
        assert_eq!(panel(&c, "delete", json!({ "id": id })).await.0, 200);
        assert_eq!(all(&c).await["tickets"], json!([]));
        assert_eq!(all(&c).await["work"], json!([]));
    }
}

#[tokio::test]
async fn what_is_wrong_is_refused() {
    let c = site(Db::memory()).await;
    let token = invite(&c, "Anna").await;
    for (wrong, status) in [
        (json!({ "text": "  " }), 400),
        (json!({ "text": "a".repeat(5001) }), 400),
        (json!({ "text": "a", "page": "https://evil.example" }), 400),
        (
            json!({ "text": "a", "picture": "https://evil.example/a.png" }),
            400,
        ),
        (
            json!({ "text": "a", "picture": "data:image/svg+xml;base64,AAAA" }),
            400,
        ),
    ] {
        let (got, said) = send(&c, &token, "comment", wrong).await;
        assert_eq!(got, status, "{said}");
    }
    let (_, sent) = send(
        &c,
        &token,
        "comment",
        json!({ "text": "Ask ada@example.com" }),
    )
    .await;
    let id = &sent["number"];
    let (_, second) = send(&c, &token, "comment", json!({ "text": "Another" })).await;
    assert!(second["number"].as_i64() > id.as_i64() && id.as_i64() > Some(0));
    assert_ne!(invite(&c, "Ben").await, token);
    for wrong in [
        json!({ "id": id, "state": "lost" }),
        json!({ "id": id, "priority": "now" }),
        json!({ "id": id, "due": "tomorrow" }),
        json!({ "id": id, "sender": "me" }),
    ] {
        let (got, said) = panel(&c, "change", wrong).await;
        assert!([400, 422].contains(&got), "{got} {said}");
    }
    assert_eq!(
        panel(&c, "change", json!({ "id": 99, "state": "done" }))
            .await
            .0,
        404
    );
    assert_eq!(all(&c).await["tickets"][0]["state"], "new");
}
