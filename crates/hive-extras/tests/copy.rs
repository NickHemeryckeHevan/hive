//! The test copy, for real: this program starts itself again in another folder, as an app does.

mod common;

use std::time::Duration;

use hive::hive_admin::{Need, Plugin, PluginInfo, Setting};
use hive::hive_extras::{Cookies, TestCopy, is_test_copy};
use hive::prelude::*;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use common::{app, folder, switch_on};

/// Sends things, so it has to be off in the copy.
struct Sender;

impl Plugin for Sender {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("sender", "Sender").setting(Setting::secret("key", "Key"))
    }

    fn needs(&self) -> Vec<Need> {
        vec![Need::SendsTo("elsewhere".into())]
    }
}

fn panel(db: &Db) -> Admin {
    let copy = TestCopy::new("data/test")
        .database(db.clone())
        .files("uploads")
        .reads("static");
    Admin::new()
        .plugin(copy.env("PAYMENT", "pretend"))
        .plugin(Sender)
        .plugin(Cookies::new())
}

#[get("/")]
async fn home() -> &'static str {
    "the site"
}

/// What `connection: close` gives.
async fn ask(port: u16, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let ask = format!("GET {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n");
    stream.write_all(ask.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::main]
async fn main() {
    let db = Db::open("sqlite:data/shop.db");
    if is_test_copy() {
        assert_eq!(std::env::var("PAYMENT").as_deref(), Ok("pretend"));
        let config = Config::new().set("SECRET_KEY", "k");
        let app = App::new().config(config).with(SessionConfig::default());
        let panel = panel(&db).login_with(|_, _| async { Ok(true) });
        let app = app.with(panel);
        app.run("127.0.0.1:0").await.unwrap();
        return;
    }
    let site = folder();
    std::env::set_current_dir(&site).unwrap();
    for name in ["uploads", "static"] {
        std::fs::create_dir(name).unwrap();
        std::fs::write(format!("{name}/a.txt"), name).unwrap();
    }
    for sql in [
        "CREATE TABLE plants (name TEXT)",
        "INSERT INTO plants VALUES ('fern')",
        "CREATE TABLE people (name TEXT)",
        "INSERT INTO people VALUES ('Rosa from the test')",
    ] {
        db.run(sql, params![]).await.unwrap();
    }
    let c = app(panel(&db), |app| app).await;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_eq!(
        switch_on(&c, "sender", json!({ "key": "very secret" }))
            .await
            .0,
        200
    );
    assert_eq!(
        switch_on(&c, "cookie", json!({ "title": "Our cookies" }))
            .await
            .0,
        200
    );
    let settings = json!({ "port": port, "empty": "people\nnothing" });
    assert_eq!(switch_on(&c, "copy", settings).await.0, 200);
    let act = async |what: &str| {
        let r = c
            .post("/admin/_tool/copy/page")
            .form(&[("do", what)])
            .send()
            .await;
        r.assert_status(200);
        r.text()
    };

    let said = act("make").await;
    assert!(said.contains("The copy is ready."), "{said}");
    let answer = ask(port, "/").await;
    assert!(
        answer.starts_with("HTTP/1.1 30") && !answer.contains("the site"),
        "{answer}"
    );
    assert!(ask(port, "/admin/login").await.starts_with("HTTP/1.1 200"));
    c.get("/").send().await.assert_status(200);

    let copy = Db::open("sqlite:data/test/data/shop.db");
    let count = async |table: &str| -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        copy.value(&sql, params![]).await.unwrap()
    };
    assert_eq!((count("plants").await, count("people").await), (1, 0));
    let file = std::fs::read("data/test/data/shop.db").unwrap();
    assert!(
        !String::from_utf8_lossy(&file).contains("Rosa"),
        "erased is gone"
    );
    copy.run("DELETE FROM plants", params![]).await.unwrap();
    let real: i64 = db
        .value("SELECT COUNT(*) FROM plants", params![])
        .await
        .unwrap();
    assert_eq!(real, 1);
    std::fs::write("data/test/uploads/a.txt", "other").unwrap();
    assert_eq!(std::fs::read_to_string("uploads/a.txt").unwrap(), "uploads");
    assert_eq!(
        std::fs::read_to_string("data/test/static/a.txt").unwrap(),
        "static"
    );
    let plugins = std::fs::read_to_string("data/test/data/admin-plugins.json").unwrap();
    assert!(!plugins.contains("very secret"), "{plugins}");
    let plugins: Value = serde_json::from_str(&plugins).unwrap();
    assert_eq!(plugins["plugins"]["sender"]["on"], false);
    assert_eq!(
        plugins["plugins"]["cookie"]["settings"]["title"],
        "Our cookies"
    );

    // Stopping, and nothing else is ever erased.
    assert!(act("stop").await.contains("The copy is stopped."));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
    );
    std::fs::remove_file("data/test/this-is-a-test-copy").unwrap();
    assert!(act("make").await.contains("holds something else"));
    assert!(std::fs::exists("data/test/uploads/a.txt").unwrap());
    println!("the test copy works");
}
