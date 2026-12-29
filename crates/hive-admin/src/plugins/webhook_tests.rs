use std::sync::Arc;

use rustls::pki_types::PrivateKeyDer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

#[test]
fn addresses() {
    for ok in [
        "https://example.com/hook?key=1",
        "https://example.com:8443",
        "https://1.1.1.1/",
        "https://[2606:4700::1111]/x",
    ] {
        assert!(address(ok, true).is_ok(), "{ok}");
    }
    for no in [
        "",
        "example.com",
        "http://example.com/",
        "https://me:pw@example.com/",
        "https://localhost/",
        "https://127.0.0.1/",
        "https://10.1.2.3/",
        "https://172.20.0.1/",
        "https://192.168.0.10/",
        "https://169.254.169.254/latest/meta-data",
        "https://100.64.0.1/",
        "https://0.0.0.0/",
        "https://[::1]/",
        "https://[fd00::1]/",
        "https://[fe80::1]/",
        "https://[::ffff:127.0.0.1]/",
        "https://[::ffff:c0a8:1]/",
        "https://[64:ff9b::7f00:1]/",
        "https://[2002:7f00:1::]/",
    ] {
        assert!(address(no, true).is_err(), "{no}");
    }
}

#[test]
fn chosen_events() {
    assert!(wants("", "order.created") && wants(" ", "x"));
    assert!(wants("a, order.created", "order.created"));
    assert!(wants("order.*", "order.created"));
    assert!(!wants("order.*, x", "stock.low"));
}

#[test]
fn signatures() {
    // printf '1700000000.{"a":1}' | openssl dgst -sha256 -hmac secret
    assert_eq!(
        signature("secret", 1_700_000_000, r#"{"a":1}"#),
        "sha256=49f24e537407743fa4a0242bb63b94b9a47ee99cbbe071ccd8a22550ae411686"
    );
}

/// A server with a certificate of its own, that answers each request with the next of `answers`.
/// Gives its address, the plugin that trusts it, and what it received.
async fn receiver(answers: Vec<&'static str>) -> (String, Webhook, Arc<Mutex<Vec<String>>>) {
    let made = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let key = PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&received);
    tokio::spawn(async move {
        for answer in answers {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = acceptor.accept(stream).await.unwrap();
            let mut raw = Vec::new();
            // The body is JSON and the last thing sent.
            while !raw.ends_with(b"}") {
                let mut part = [0; 4096];
                let n = stream.read(&mut part).await.unwrap();
                raw.extend_from_slice(&part[..n]);
            }
            log.lock().unwrap().push(String::from_utf8(raw).unwrap());
            stream.write_all(answer.as_bytes()).await.unwrap();
            let _ = stream.shutdown().await;
        }
    });

    let mut roots = RootCertStore::empty();
    roots.add(made.cert.der().clone()).unwrap();
    let hook = Webhook {
        tls: OnceLock::from(connector(roots)),
        only_public: false,
        pauses: [Duration::from_millis(5); 2],
        ..Webhook::new()
    };
    (format!("https://localhost:{port}/hook"), hook, received)
}

fn settings(url: &str) -> Settings {
    [("url", url), ("secret", "s3cret"), ("events", "order.*")]
        .into_iter()
        .collect()
}

#[tokio::test]
async fn events_arrive_signed_and_are_tried_again() {
    let (url, hook, received) = receiver(vec![
        "HTTP/1.1 503 Busy\r\ncontent-length: 0\r\n\r\n",
        "HTTP/1.1 204 OK\r\n\r\n",
    ])
    .await;
    let settings = settings(&url);
    let data = json!({ "total": 12 });
    let other = hook.send(&settings, "stock.low", &data).await;
    assert!(other.is_ok() && received.lock().unwrap().is_empty());
    hook.send(&settings, "order.created", &data).await.unwrap();

    let received = received.lock().unwrap().clone();
    assert_eq!(received.len(), 2, "the first try got a 503");
    let (head, body) = received[1].split_once("\r\n\r\n").unwrap();
    let value = |name: &str| {
        let line = head
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name}: ")));
        line.unwrap_or_else(|| panic!("no {name} in {head}"))
            .to_string()
    };
    assert!(head.starts_with("POST /hook HTTP/1.1"), "{head}");
    let at = value("hive-timestamp").parse().unwrap();
    assert_eq!(value("hive-signature"), signature("s3cret", at, body));
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        (&body["event"], &body["data"]),
        (&json!("order.created"), &data)
    );
    assert_eq!(body["id"], value("hive-delivery"));

    assert_eq!(hook.sent.lock().unwrap()[0].result, "Arrived (204)");
    assert_eq!(hook.health(&settings), Health::Ok);
}

#[tokio::test]
async fn what_fails_is_sent_again_later() {
    const BUSY: &str = "HTTP/1.1 503 Busy\r\ncontent-length: 0\r\n\r\n";
    let answers = vec![BUSY, BUSY, BUSY, "HTTP/1.1 204 OK\r\n\r\n"];
    let (url, hook, received) = receiver(answers).await;
    let settings = settings(&url);
    let data = json!({ "customer": { "email": "Ada@example.com" } });
    let failed = hook.send(&settings, "order.created", &data).await;
    assert!(failed.unwrap_err().contains("503"));
    let warning = Health::Warning("1 event waits to be sent again.".into());
    assert_eq!(hook.health(&settings), warning);
    let one = hook.waiting()[0].clone();
    assert!(one.is_about("ada@example.com") && !one.is_about("example.com"));

    let said = hook.send_again(&settings).await.unwrap();
    assert_eq!(said, "1 of 1 arrived.");
    assert_eq!(hook.health(&settings), Health::Ok);
    let received = received.lock().unwrap().clone();
    let bodies: Vec<&str> = received
        .iter()
        .map(|r| r.split_once("\r\n\r\n").unwrap().1)
        .collect();
    assert_eq!(
        bodies[0], bodies[3],
        "the same id, so the other side can tell"
    );
}

#[tokio::test]
async fn redirects_and_private_addresses_are_refused() {
    let moved = "HTTP/1.1 302 Found\r\nlocation: https://localhost/x\r\ncontent-length: 0\r\n\r\n";
    let (url, mut hook, received) = receiver(vec![moved, moved]).await;
    let failed = hook.send(&settings(&url), "order.x", &json!(1)).await;
    let failed = failed.unwrap_err();
    assert!(failed.contains("it redirects"), "{failed}");
    assert!(hook.waiting().is_empty(), "another try would not help");
    assert_eq!(
        received.lock().unwrap().len(),
        1,
        "not followed, not tried again"
    );

    // A name that leads to this machine is found out when it is looked up.
    hook.only_public = true;
    let uri: Uri = url.parse().unwrap();
    let problem = hook.post(&uri, &[], Bytes::new()).await.err().unwrap();
    assert!(problem.text.contains("private") && !problem.again);
    assert_eq!(received.lock().unwrap().len(), 1);
}
