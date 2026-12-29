//! CORS, headers, limits, ids, health checks, live events and background work.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use hive::prelude::*;

fn plain() -> App {
    App::new()
        .config(Config::new().set("SECRET_KEY", "test"))
        .manual_routes()
}

fn preflight(client: &TestClient, path: &str, origin: &str) -> impl Future<Output = TestResponse> {
    let ask = client
        .request(Method::OPTIONS, path)
        .header("origin", origin);
    ask.header("access-control-request-method", "PUT")
        .header("access-control-request-headers", "content-type, x-own")
        .send()
}

#[tokio::test]
async fn cors_for_named_sites() {
    let client = TestClient::from_app(
        plain()
            .with(SessionConfig::default())
            // Would refuse the preflight, which has no cookies.
            .before_request(|req| async move {
                match req.cookie("hive_session") {
                    None if req.path() == "/secret" => Err(HttpError::unauthorized("log in")),
                    _ => Ok(None),
                }
            })
            .with(Cors::allow("https://app.example.com/").and("https://*.partner.be"))
            .put("/tasks", || async { "saved" })
            .get("/secret", || async { "secret" }),
    );
    let ours = "https://app.example.com";

    let asked = preflight(&client, "/secret", ours).await;
    asked.assert_status(204);
    assert_eq!(asked.header("access-control-allow-origin"), Some(ours));
    assert_eq!(
        asked.header("access-control-allow-credentials"),
        Some("true")
    );
    assert_eq!(asked.header("access-control-allow-methods"), Some("PUT"));
    assert_eq!(
        asked.header("access-control-allow-headers"),
        Some("content-type, x-own")
    );

    // Named sites may also change things, though other sites may not.
    let put = |origin: &'static str| {
        let put = client.put("/tasks").header("origin", origin);
        put.header("sec-fetch-site", "cross-site").send()
    };
    put(ours).await.assert_status(200);
    put("https://shop.partner.be").await.assert_status(200);
    let evil = put("https://evil.com").await;
    evil.assert_status(403);
    assert_eq!(evil.header("access-control-allow-origin"), None);
    assert_eq!(evil.header("vary"), Some("origin"));
    let asked = preflight(&client, "/tasks", "https://evil.com").await;
    assert_eq!(asked.header("access-control-allow-origin"), None);

    // Error answers can be read as well.
    for (path, status) in [("/secret", 401), ("/nowhere", 404)] {
        let error = client.get(path).header("origin", ours).send().await;
        error.assert_status(status);
        assert_eq!(error.header("access-control-allow-origin"), Some(ours));
    }
    // In production the development server of a frontend is a stranger.
    let dev = client
        .get("/nowhere")
        .header("origin", "http://localhost:5173");
    assert_eq!(dev.send().await.header("access-control-allow-origin"), None);
}

#[tokio::test]
async fn cors_for_everyone_and_mistakes() {
    let client = TestClient::from_app(plain().with(Cors::allow_any()).get("/", || async { "hi" }));
    let hi = client
        .get("/")
        .header("origin", "https://any.org")
        .send()
        .await;
    assert_eq!(hi.header("access-control-allow-origin"), Some("*"));
    assert_eq!(hi.header("access-control-allow-credentials"), None);

    let debug = Config::new().set("DEBUG", true);
    let app = App::new().config(debug).manual_routes();
    let client = TestClient::from_app(
        app.with(Cors::allow("https://a.be"))
            .get("/", || async { "hi" }),
    );
    let vite = "http://localhost:5173";
    let hi = client.get("/").header("origin", vite).send().await;
    assert_eq!(hi.header("access-control-allow-origin"), Some(vite));

    for wrong in ["app.example.com", "*", "https://a.be/app"] {
        let error = plain()
            .with(Cors::allow(wrong))
            .build()
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(wrong), "{error}");
    }
}

#[tokio::test]
async fn security_headers() {
    let headers = SecurityHeaders::new().https().csp("default-src 'self'");
    let client = TestClient::from_app(plain().with(headers).get("/own", || async {
        "x".into_response().header("x-frame-options", "DENY")
    }));
    let own = client.get("/own").send().await;
    assert_eq!(
        own.header("x-frame-options"),
        Some("DENY"),
        "the handler knows better"
    );
    let missing = client.get("/nowhere").send().await;
    assert_eq!(missing.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(missing.header("x-frame-options"), Some("SAMEORIGIN"));
    assert_eq!(
        missing.header("content-security-policy"),
        Some("default-src 'self'")
    );
    assert!(missing.header("strict-transport-security").is_some());
}

#[tokio::test]
async fn limits() {
    let login = RateLimit::per_minute(2).path("/login").method(Method::POST);
    let by_key = RateLimit::per_minute(1)
        .path("/api")
        .by(|req| req.header("x-key").map(str::to_string));
    let client = TestClient::from_app(
        plain()
            .with(login)
            .with(by_key)
            .with(Cors::allow("https://a.be"))
            .get("/login", || async { "form" })
            .post("/login", || async { "in" })
            .get("/loginx", || async { "other" })
            .get("/api/a", || async { "a" }),
    );
    for _ in 0..2 {
        client.post("/login").send().await.assert_status(200);
    }
    let full = client
        .post("/%6Cogin")
        .header("origin", "https://a.be")
        .send()
        .await;
    full.assert_status(429);
    assert_eq!(full.header("retry-after"), Some("30"));
    assert_eq!(
        full.header("access-control-allow-origin"),
        Some("https://a.be")
    );
    for _ in 0..5 {
        client.get("/login").send().await.assert_status(200);
        client.get("/loginx").send().await.assert_status(200);
        client.get("/api/a").send().await.assert_status(200);
    }
    let with_key = |key: &'static str| client.get("/api/a").header("x-key", key).send();
    with_key("one").await.assert_status(200);
    with_key("one").await.assert_status(429);
    with_key("two").await.assert_status(200);
}

#[tokio::test]
async fn ids_and_health() {
    let works = Arc::new(AtomicBool::new(true));
    let check = Arc::clone(&works);
    let app = |proxies: i64| {
        let check = Arc::clone(&check);
        App::new()
            .config(Config::new().set("TRUSTED_PROXIES", proxies))
            .manual_routes()
            .with(RequestLog)
            .with(Health::new())
            .health_check("mail", move || {
                let ok = check.load(Ordering::Relaxed);
                async move { ok.then_some(()).ok_or(HttpError::internal("secret detail")) }
            })
            .get("/id", || async { request().id().unwrap() })
            .get("/boom", || async {
                Err::<(), _>(HttpError::internal("secret detail"))
            })
    };
    let client = TestClient::from_app(app(0));
    let one = client
        .get("/id")
        .header("x-request-id", "mine")
        .send()
        .await;
    assert_eq!(one.header("x-request-id"), Some(one.text().as_str()));
    assert_ne!(one.text(), "mine", "anyone can send that");
    let boom = client.get("/boom").send().await;
    let body: serde_json::Value = boom.json();
    assert_eq!(body["request_id"].as_str(), boom.header("x-request-id"));
    assert!(!boom.text().contains("secret"));

    let behind = TestClient::from_app(app(1));
    let sent = behind
        .get("/id")
        .header("x-request-id", "from-proxy-1")
        .send()
        .await;
    assert_eq!(sent.text(), "from-proxy-1");
    let odd = behind
        .get("/id")
        .header("x-request-id", "a b\"<")
        .send()
        .await;
    assert_ne!(odd.text(), "a b\"<");

    client.get("/health").send().await.assert_status(200);
    client.get("/health/ready").send().await.assert_status(200);
    works.store(false, Ordering::Relaxed);
    let ready = client.get("/health/ready").send().await;
    ready.assert_status(503);
    assert_eq!(
        ready.json::<serde_json::Value>()["checks"]["mail"],
        "failed"
    );
    assert!(!ready.text().contains("secret"));
    client.get("/health").send().await.assert_status(200);
}

/// Everything the server sends to one listener until it closes the connection.
async fn listen(server: &TestServer, path: &str) -> tokio::net::TcpStream {
    use tokio::io::AsyncWriteExt;
    let mut socket = tokio::net::TcpStream::connect(server.addr()).await.unwrap();
    let ask = format!("GET {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n");
    socket.write_all(ask.as_bytes()).await.unwrap();
    socket
}

async fn rest_of(mut socket: tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;
    let mut text = String::new();
    let read = socket.read_to_string(&mut text);
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .expect("the stream ends")
        .unwrap();
    text
}

#[tokio::test]
async fn live_events() {
    let left = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&left);
    let app = plain()
        .state(Live::new())
        .get("/count", || async {
            Events::new(|mut out| async move {
                for n in 1..=3 {
                    out.send(&json!({ "n": n, "text": "a\nb" })).await?;
                }
                Ok(())
            })
        })
        .get("/live", || async { state::<Live>().events() })
        .get("/forever", move || {
            struct Leaving(Arc<AtomicUsize>);
            impl Drop for Leaving {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
            let leaving = Leaving(Arc::clone(&count));
            async move {
                Events::new(|_| async move {
                    let _leaving = leaving;
                    std::future::pending().await
                })
            }
        })
        .build()
        .unwrap();
    let live = app.state::<Live>().unwrap();
    let server = TestServer::start(app).await;

    let text = rest_of(listen(&server, "/count").await).await;
    assert!(text.contains("text/event-stream"));
    assert_eq!(text.matches("data: {").count(), 3, "{text}");
    assert!(text.contains(r#"data: {"n":1,"text":"a\nb"}"#), "{text}");

    drop(listen(&server, "/forever").await);
    let (one, two) = (
        listen(&server, "/live").await,
        listen(&server, "/live").await,
    );
    for _ in 0..200 {
        if live.listeners() == 2 && left.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(live.listeners(), 2);
    assert_eq!(
        left.load(Ordering::SeqCst),
        1,
        "it stops when the visitor leaves"
    );
    live.send("task", &json!({ "id": 7 }));
    // An open page doesn't keep the server from stopping.
    let start = std::time::Instant::now();
    let (_, one, two) = tokio::join!(server.stop(), rest_of(one), rest_of(two));
    assert!(start.elapsed() < Duration::from_secs(3));
    for text in [one, two] {
        assert!(text.contains("event: task\ndata: {\"id\":7}"), "{text}");
    }
}

#[tokio::test]
async fn work_after_the_answer() {
    let done = Arc::new(AtomicUsize::new(0));
    let app = plain()
        .state(Arc::clone(&done))
        .post("/start", || async {
            background(async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                state::<Arc<AtomicUsize>>().fetch_add(1, Ordering::SeqCst);
            });
            background(async { panic!("only this one breaks") });
            StatusCode::ACCEPTED
        })
        .build()
        .unwrap();
    let client = TestClient::new(app.clone());
    let server = TestServer::start(app).await;
    client.post("/start").send().await.assert_status(202);
    assert_eq!(done.load(Ordering::SeqCst), 0);
    server.stop().await;
    assert_eq!(done.load(Ordering::SeqCst), 1, "stopping waits for it");
}

#[tokio::test]
async fn starting() {
    let count = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&count);
    let app = plain()
        .on_start(move |_| {
            let c = Arc::clone(&c);
            async move {
                c.fetch_add(1, Ordering::SeqCst);
            }
        })
        .get("/", || async { "up" });
    let client = TestClient::from_app(app);
    client.get("/").send().await.assert_status(200);
    client.get("/").send().await.assert_status(200);
    assert_eq!(count.load(Ordering::SeqCst), 1);

    let broken = plain().on_start(|_| async { Err::<(), _>(HttpError::internal("no cache")) });
    let error = broken
        .build()
        .unwrap()
        .start()
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("no cache"), "{error}");
}
