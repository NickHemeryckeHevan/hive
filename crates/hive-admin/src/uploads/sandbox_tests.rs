use super::*;
use crate::outside::tests::server;

/// A plugin written by hand, with a description in it.
fn plugin(about: Value, code: &str) -> Vec<u8> {
    let mut all = json!({ "hive": 1, "key": "test", "name": "Test", "version": "1" });
    for (key, value) in about.as_object().unwrap() {
        all[key] = value.clone();
    }
    let mut file = wat::parse_str(code).unwrap();
    section(&mut file, SECTION, all.to_string().as_bytes());
    file
}

/// Add a custom section to a wasm file.
fn section(file: &mut Vec<u8>, name: &str, data: &[u8]) {
    let number = |mut n: usize| {
        let mut out = Vec::new();
        while n > 127 {
            out.push((n as u8 & 127) | 128);
            n >>= 7;
        }
        out.push(n as u8);
        out
    };
    let mut inside = number(name.len());
    inside.extend_from_slice(name.as_bytes());
    inside.extend_from_slice(data);
    file.push(0);
    file.extend(number(inside.len()));
    file.extend(inside);
}

const USES: &str = r#"
    (import "hive" "ask" (func $ask (param i32 i32) (result i32)))
    (import "hive" "read" (func $read (param i32)))
    (import "hive" "answer" (func $answer (param i32 i32)))"#;

/// Does this and nothing else when it is called; `$n` is the length of what waits.
fn does(work: &str) -> Vec<u8> {
    let code = format!(
        r#"(module {USES} (memory (export "memory") 4)
        (func (export "hive_call") (param $n i32) (local $l i32) {work}))"#
    );
    plugin(json!({}), &code)
}

/// Asks this one thing, and answers with what it got.
fn asks(about: Value, question: &Value) -> Vec<u8> {
    let question = question.to_string();
    let quoted = question.replace('\\', "\\\\").replace('"', "\\\"");
    let code = format!(
        r#"(module {USES} (memory (export "memory") 40) (data (i32.const 0) "{quoted}")
        (func (export "hive_call") (param $n i32) (local $l i32)
            (local.set $l (call $ask (i32.const 0) (i32.const {})))
            (call $read (i32.const 70000))
            (call $answer (i32.const 70000) (local.get $l))))"#,
        question.len()
    );
    plugin(about, &code)
}

const SMALL: Budget = Budget {
    steps: 15_000_000,
    time: Duration::from_secs(5),
};

fn run_with(
    file: &[u8],
    what: Value,
    outside: Outside,
    settings: Settings,
) -> Result<Done, String> {
    let (manifest, sandbox) = Sandbox::open(file)?;
    let shelf = Shelf::open("/nonexistent/test.json".into())?;
    shelf.set("count", json!(4)).unwrap();
    let means = Means {
        manifest: Arc::new(manifest),
        shelf: Arc::new(shelf),
        outside: Arc::new(outside),
        settings: Arc::new(settings),
    };
    sandbox.run(&what, SMALL, means, Handle::current())
}

async fn run(file: Vec<u8>, what: Value) -> Result<Done, String> {
    let work = move || run_with(&file, what, Outside::new(), Settings::default());
    tokio::task::spawn_blocking(work).await.unwrap()
}

#[tokio::test]
async fn it_hears_what_to_do_and_answers() {
    // `{"ok":` + what it read + `}`
    let echo = plugin(
        json!({}),
        &format!(
            r#"(module {USES} (memory (export "memory") 4) (data (i32.const 100) "{{\"ok\":")
            (func (export "hive_call") (param $n i32)
                (call $read (i32.const 106))
                (i32.store8 (i32.add (i32.const 106) (local.get $n)) (i32.const 125))
                (call $answer (i32.const 100) (i32.add (local.get $n) (i32.const 7)))))"#
        ),
    );
    let what = json!({ "call": "job", "with": { "é": [1, null] } });
    assert_eq!(run(echo, what.clone()).await.unwrap().value, what);
}

#[tokio::test]
async fn questions_and_answers() {
    let ask = |question: Value| async move {
        let sends = json!({ "sends": [{ "name": "test.done" }] });
        run(asks(sends, &question), Value::Null).await
    };
    let value = |done: Result<Done, String>| done.unwrap().value;
    let get = json!({ "do": "get", "name": "count" });
    assert_eq!(value(ask(get).await), json!(4));
    let add = json!({ "do": "add", "name": "count", "by": 2 });
    assert_eq!(value(ask(add).await), json!(6));
    assert_eq!(value(ask(json!({ "do": "names" })).await), json!(["count"]));
    let random = value(ask(json!({ "do": "random" })).await);
    assert_eq!(random.as_str().unwrap().len(), 64);
    let emit = |name: &str| ask(json!({ "do": "emit", "name": name, "data": 7 }));
    let done = emit("test.done").await.unwrap();
    assert_eq!(done.events, [("test.done".to_string(), json!(7))]);
    assert!(
        emit("order.paid")
            .await
            .unwrap_err()
            .contains("not in `sends`")
    );

    for odd in [
        json!({ "do": "read_file", "name": "/etc/passwd" }),
        json!({ "do": "get" }),
        json!({ "do": "get", "name": "x", "more": 1 }),
        json!("get"),
    ] {
        let why = ask(odd.clone()).await.unwrap_err();
        assert!(why.contains("can't be read"), "{odd}: {why}");
    }
}

#[tokio::test]
async fn what_misbehaves_is_stopped() {
    let many = "(loop $l (drop (call $ask (i32.const 0) (i32.const 0))) (br $l))";
    let deep = r#"(module (memory (export "memory") 1) (func $f (export "hive_call") (param i32)
        (call $f (i32.const 1))))"#;
    let start = r#"(module (memory (export "memory") 1) (func (export "hive_call") (param i32))
        (func $s (loop $l (br $l))) (start $s))"#;
    for (work, file) in [
        ("busy for too long", does("(loop $l (br $l))")),
        ("busy for too long", plugin(json!({}), start)),
        // 1 GB, and one piece at a time.
        (
            "too much memory",
            does("(drop (memory.grow (i32.const 16000)))"),
        ),
        (
            "too much memory",
            does("(loop $l (drop (memory.grow (i32.const 1))) (br $l))"),
        ),
        ("calling itself", plugin(json!({}), deep)),
        ("asked too many", does(many)),
        ("crashed", does("unreachable")),
        ("crashed", does("(drop (i32.load (i32.const 9999999)))")),
        (
            "outside its memory",
            does("(call $read (i32.const 262143))"),
        ),
        ("outside its memory", does("(call $read (i32.const -1))")),
        (
            "outside its memory",
            does("(call $answer (i32.const 262143) (i32.const 2))"),
        ),
        (
            "outside its memory",
            does("(call $answer (i32.const -1) (i32.const 1))"),
        ),
        (
            "too much at once",
            does("(call $answer (i32.const 0) (i32.const -1))"),
        ),
        ("no answer", does("")),
        (
            "can't be read",
            does("(call $answer (i32.const 0) (i32.const 3))"),
        ),
    ] {
        let why = run(file, json!("a".repeat(100))).await.unwrap_err();
        assert!(why.contains(work), "{work}: {why}");
    }
}

#[tokio::test]
async fn what_is_not_a_plugin() {
    let good = does("");
    let why = |file: &[u8]| Sandbox::open(file).err().unwrap_or_default();
    assert_eq!(why(&good), "");
    assert!(why(b"PK\x03\x04").contains("a .wasm file"));
    assert!(why(&good[..good.len() - 5]).contains("damaged"));
    let bare = wat::parse_str("(module)").unwrap();
    assert!(why(&bare).contains("no description"));
    let mut twice = good.clone();
    section(&mut twice, SECTION, b"{}");
    assert!(why(&twice).contains("two descriptions"));
    assert!(why(&plugin(json!({ "key": "NO" }), "(module)")).contains("key"));
    assert!(why(&plugin(json!({}), "(module)")).contains("hive_call"));

    let wants = |import: &str| {
        let code = format!(
            r#"(module (import {import}) (memory (export "memory") 1)
            (func (export "hive_call") (param i32)))"#
        );
        why(&plugin(json!({}), &code))
    };
    let files = r#""wasi_snapshot_preview1" "path_open" (func)"#;
    assert!(wants(files).contains("`wasi_snapshot_preview1.path_open`"));
    assert!(wants(r#""hive" "run" (func)"#).contains("`hive.run`"));
    assert!(
        wants(r#""hive" "ask" (func)"#).contains("`hive.ask`"),
        "another type"
    );
    assert!(wants(r#""hive" "read" (func (param i32))"#).is_empty());
}

#[tokio::test]
async fn requests_only_go_where_it_was_allowed() {
    const HELLO: &str =
        "HTTP/1.1 200 OK\r\nx-a: 1\r\nset-cookie: a=b\r\ncontent-length: 5\r\n\r\nhello";
    let (address, outside, received) = server(vec![HELLO, HELLO]).await;
    let port = address.rsplit(':').next().unwrap().to_string();
    let ask = |hosts: Value, more: Value| {
        let mut question = json!({ "do": "fetch", "url": format!("{address}/x?y=1") });
        for (key, value) in more.as_object().unwrap() {
            question[key] = value.clone();
        }
        let setting = json!([{ "key": "url", "label": "Address", "kind": "text" }]);
        asks(json!({ "hosts": hosts, "settings": setting }), &question)
    };
    let filled = |url: String| Settings::from_iter([("url", url)]);
    // `localhost` can't be written in `hosts`, so here it is always the address in a setting.
    let good = ask(
        json!(["setting:url"]),
        json!({ "method": "POST", "headers": [["Authorization", "Bearer k"]], "body": "hi" }),
    );
    let at = filled(format!("{address}/other"));
    let work = move || {
        let done = run_with(&good, Value::Null, outside, at).unwrap();
        assert_eq!(
            done.value,
            json!({ "status": 200, "body": "hello", "headers": { "x-a": "1", "content-length": "5" } })
        );
    };
    tokio::task::spawn_blocking(work).await.unwrap();
    let sent = received.lock().unwrap()[0].clone();
    assert!(sent.starts_with("POST /x?y=1 HTTP/1.1") && sent.ends_with("\r\n\r\nhi"));
    assert!(sent.contains("authorization: Bearer k"));

    let refused = |file: Vec<u8>, settings: Settings, only_public: bool| async move {
        let (_, mut outside, _) = server(Vec::new()).await;
        outside.only_public = only_public;
        let work = move || run_with(&file, Value::Null, outside, settings);
        let ran = tokio::task::spawn_blocking(work).await.unwrap();
        ran.unwrap_err()
    };
    let all = json!(["setting:url", "api.example.com", "*.example.org"]);
    let other_port = filled(format!(
        "https://localhost:{}",
        port.parse::<u32>().unwrap() - 1
    ));
    for (more, settings) in [
        (json!({}), Settings::default()),
        (json!({}), other_port),
        (
            json!({ "url": "https://example.com/" }),
            Settings::default(),
        ),
        (
            json!({ "url": "https://api.example.com:8443/" }),
            Settings::default(),
        ),
        (
            json!({ "url": "https://api.example.com.evil.test/" }),
            Settings::default(),
        ),
        (
            json!({ "url": "https://evilexample.org/" }),
            Settings::default(),
        ),
    ] {
        let why = refused(ask(all.clone(), more.clone()), settings, false).await;
        assert!(why.contains("not in `hosts`"), "{more}: {why}");
    }
    let here = filled(address.clone());
    let why = refused(ask(all.clone(), json!({})), here, true).await;
    assert!(why.contains("private network"), "{why}");
    let plain = ask(all.clone(), json!({ "url": "http://api.example.com/" }));
    assert!(
        refused(plain, Settings::default(), true)
            .await
            .contains("https://")
    );
    let host = ask(
        all,
        json!({ "url": "https://api.example.com", "headers": [["Host", "x"]] }),
    );
    let why = refused(host, Settings::default(), true).await;
    assert!(why.contains("headers"), "{why}");
}

/// `cargo test --release -- --ignored --nocapture speed`: how long the budgets are in seconds.
#[tokio::test]
#[ignore = "only to measure"]
async fn speed() {
    let work = "(loop $l (local.set $l (i32.add (local.get $l) (i32.const 1))) (br $l))";
    let start = Instant::now();
    for _ in 0..50 {
        run(does(work), Value::Null).await.unwrap_err();
    }
    let steps = 50 * SMALL.steps / 1_000_000;
    let took = start.elapsed().as_secs_f64();
    println!("{:.0} million steps a second", steps as f64 / took);
}
