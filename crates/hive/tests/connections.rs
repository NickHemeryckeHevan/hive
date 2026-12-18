//! Behaviour that needs a real connection: stopping, time limits, visitors leaving, WebSockets.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hive::prelude::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite;

static SLOW_STARTED: Notify = Notify::const_new();
static LEFT: Notify = Notify::const_new();
static FINISHED: AtomicBool = AtomicBool::new(false);

#[get("/slow")]
async fn slow() -> Reply {
    SLOW_STARTED.notify_one();
    tokio::time::sleep(Duration::from_millis(400)).await;
    "done"
}

#[get("/forever")]
async fn forever() -> Reply {
    SLOW_STARTED.notify_one();
    std::future::pending::<()>().await;
    FINISHED.store(true, Ordering::SeqCst);
}

#[teardown_request]
async fn teardown(err: Option<HttpError>) {
    if err.is_some_and(|e| e.status.as_u16() == 499) && request().path() == "/forever" {
        LEFT.notify_one();
    }
}

#[get("/ip")]
async fn ip() -> Reply {
    request().remote_addr.unwrap().to_string()
}

#[post("/body")]
async fn body(text: Form<std::collections::HashMap<String, String>>) -> Reply {
    text.len().to_string()
}

#[websocket("/ws/<room>")]
async fn chat(mut ws: WebSocket, room: String, agent: Headers) -> Reply {
    let known = agent.contains_key("host");
    ws.send(format!("{room} {known} {}", request().path()))
        .await?;
    while let Some(msg) = ws.recv().await {
        if msg.text() == Some("json") {
            ws.send_json(&json!({ "ok": true })).await?;
            continue;
        }
        if msg.text() == Some("bye") {
            return;
        }
        ws.send(msg).await?;
    }
}

#[before_request]
async fn guard() -> Result<(), HttpError> {
    if request().path() == "/ws/closed" {
        return Err(abort(401, "log in first"));
    }
    Ok(())
}

async fn server(config: Config) -> TestServer {
    TestServer::start(App::new().config(config).build().unwrap()).await
}

async fn send(server: &TestServer, raw: &str) -> TcpStream {
    let mut s = TcpStream::connect(server.addr()).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    s
}

async fn answer(mut s: TcpStream) -> String {
    let mut out = String::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_string(&mut out))
        .await
        .expect("the server closes the connection")
        .unwrap();
    out
}

#[tokio::test]
async fn running_requests_finish_on_stop_and_leaving_tears_down() {
    let s = server(Config::new()).await;
    let conn = send(&s, "GET /slow HTTP/1.1\r\nhost: x\r\n\r\n").await;
    SLOW_STARTED.notified().await;
    let ((), text) = tokio::join!(s.stop(), answer(conn));
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.ends_with("done"), "{text}");

    let s = server(Config::new()).await;
    let conn = send(&s, "GET /forever HTTP/1.1\r\nhost: x\r\n\r\n").await;
    SLOW_STARTED.notified().await;
    drop(conn);
    tokio::time::timeout(Duration::from_secs(10), LEFT.notified())
        .await
        .expect("teardown runs when the visitor leaves");
    assert!(!FINISHED.load(Ordering::SeqCst));

    // A request that never ends can't keep the server from stopping.
    let s = server(Config::new().set("SHUTDOWN_TIMEOUT", 1)).await;
    let _conn = send(&s, "GET /forever HTTP/1.1\r\nhost: x\r\n\r\n").await;
    SLOW_STARTED.notified().await;
    let started = Instant::now();
    s.stop().await;
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn slow_clients_are_cut_off() {
    let limits = Config::new()
        .set("HEADER_TIMEOUT", 1)
        .set("BODY_TIMEOUT", 1);
    let s = server(limits).await;
    let tries = [
        "",
        "P",
        "GET /ip HTTP/1.1\r\nhost: x\r\n",
        "GET /ip HTTP/1.1\r\nhost: x\r\n\r\n",
        "POST /body HTTP/1.1\r\nhost: x\r\ncontent-length: 50\r\n\r\nab",
    ];
    let answers =
        futures_util::future::join_all(tries.map(async |raw| answer(send(&s, raw).await).await));
    let answers = answers.await;
    assert_eq!(answers[0], "");
    assert_eq!(answers[1], "");
    assert!(!answers[2].contains("200"), "{}", answers[2]);
    assert!(answers[3].ends_with("127.0.0.1"), "{}", answers[3]);
    assert!(answers[4].starts_with("HTTP/1.1 408"), "{}", answers[4]);
}

#[tokio::test]
async fn too_large_bodies() {
    let s = server(Config::new().set("MAX_CONTENT_LENGTH", 10)).await;
    let post = "POST /body HTTP/1.1\r\nhost: x\r\nconnection: close\r\n";
    let text =
        answer(send(&s, &format!("{post}content-length: 11\r\n\r\na=123456789")).await).await;
    assert!(text.starts_with("HTTP/1.1 413"), "{text}");
    let chunked =
        format!("{post}transfer-encoding: chunked\r\n\r\n6\r\na=1234\r\n6\r\n567890\r\n0\r\n\r\n");
    let text = answer(send(&s, &chunked).await).await;
    assert!(text.starts_with("HTTP/1.1 413"), "{text}");
}

#[tokio::test]
async fn websockets() {
    let s = server(Config::new()).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(s.ws_url("/ws/lobby"))
        .await
        .unwrap();
    let next = async |ws: &mut tokio_tungstenite::WebSocketStream<_>| {
        ws.next()
            .await
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap()
            .to_string()
    };
    assert_eq!(next(&mut ws).await, "lobby true /ws/lobby");
    ws.send("hello".into()).await.unwrap();
    assert_eq!(next(&mut ws).await, "hello");
    ws.send("json".into()).await.unwrap();
    assert_eq!(next(&mut ws).await, r#"{"ok":true}"#);
    ws.send("bye".into()).await.unwrap();
    assert!(!matches!(ws.next().await, Some(Ok(m)) if m.is_text()));

    let refused = async |path: &str, origin: &str| {
        use tungstenite::client::IntoClientRequest;
        let mut req = s.ws_url(path).into_client_request().unwrap();
        req.headers_mut().insert("origin", origin.parse().unwrap());
        match tokio_tungstenite::connect_async(req).await {
            Err(tungstenite::Error::Http(resp)) => resp.status().as_u16(),
            other => panic!("expected a refusal, got {other:?}"),
        }
    };
    assert_eq!(refused("/ws/x", "https://evil.com").await, 403);
    assert_eq!(refused("/ws/closed", &s.url("")).await, 401);

    let plain = send(
        &s,
        "GET /ws/x HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert!(answer(plain).await.starts_with("HTTP/1.1 426"));
}
