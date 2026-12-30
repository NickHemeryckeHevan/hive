use std::sync::Mutex;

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

/// A server with a certificate of its own, that answers each request with the next of `answers`.
/// Gives its address, what can reach it, and what it received.
pub(crate) async fn server(
    answers: Vec<&'static str>,
) -> (String, Outside, Arc<Mutex<Vec<String>>>) {
    let answers = answers.into_iter().map(|answer| move || answer.to_string());
    server_with(answers.collect()).await
}

/// The same, for answers that are only known when it is their turn.
pub(crate) async fn server_with<F: Fn() -> String + Send + 'static>(
    answers: Vec<F>,
) -> (String, Outside, Arc<Mutex<Vec<String>>>) {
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
            let mut raw = String::new();
            while !is_whole(&raw) {
                let mut part = [0; 4096];
                let n = stream.read(&mut part).await.unwrap();
                raw.push_str(std::str::from_utf8(&part[..n]).unwrap());
            }
            log.lock().unwrap().push(raw);
            stream.write_all(answer().as_bytes()).await.unwrap();
            let _ = stream.shutdown().await;
        }
    });

    let mut roots = RootCertStore::empty();
    roots.add(made.cert.der().clone()).unwrap();
    let address = format!("https://localhost:{port}");
    (address, Outside::trusting(roots), received)
}

fn is_whole(raw: &str) -> bool {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "));
    body.len() >= length.map_or(0, |n| n.parse().unwrap())
}

#[tokio::test]
async fn answers_are_read_up_to_a_limit() {
    let hello = "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 5\r\n\r\nhello";
    let (address, outside, received) = server(vec![hello, hello, hello]).await;
    let to = outside.address(&format!("{address}/a?b=1")).unwrap();
    let ask = |most| outside.send(Method::GET, &to, &[], Bytes::new(), most);
    let answer = ask(5).await.ok().unwrap();
    assert_eq!((answer.status, &answer.body[..]), (200, &b"hello"[..]));
    assert_eq!(answer.headers["content-type"], "text/plain");
    assert!(received.lock().unwrap()[0].starts_with("GET /a?b=1 HTTP/1.1"));
    assert!(ask(0).await.ok().unwrap().body.is_empty());
    let problem = ask(4).await.err().unwrap();
    assert!(problem.text.contains("too large") && !problem.again);
}
