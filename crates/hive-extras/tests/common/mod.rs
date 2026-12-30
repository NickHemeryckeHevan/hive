//! What the tests of the plugins share.
#![allow(dead_code)] // not every test uses all of it

use std::path::PathBuf;

use hive::hive_admin::{Front, JsonFile};
use hive::prelude::*;
use serde_json::Value;

pub fn folder() -> PathBuf {
    let name = format!("hive-extras-{}", uuid::Uuid::new_v4().simple());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir(&folder).unwrap();
    folder
}

/// An app with this panel, and someone who is logged in to it.
pub async fn app(admin: Admin, build: impl FnOnce(App) -> App) -> TestClient {
    let admin = admin
        .front(Front::app("/nonexistent/admin.html"))
        .plugin_store(JsonFile::new(folder().join("plugins.json")))
        .login_with(|_, password| async move { Ok(password == "good") });
    let config = Config::new().set("DEBUG", false).set("SECRET_KEY", "k");
    let app = App::new().config(config).with(SessionConfig::default());
    let c = TestClient::from_app(build(app.with(admin)));
    let who = json!({ "name": "rosa", "password": "good" });
    let r = c.post("/admin/api/login").json(&who).send().await;
    r.assert_status(200);
    c
}

/// Switch a plugin on with these settings, and for the others what the form in the panel starts with.
pub async fn switch_on(c: &TestClient, key: &str, settings: Value) -> (u16, Value) {
    let path = format!("/admin/api/plugins/{key}");
    let form = get(c, &path).await.1;
    let mut all = serde_json::Map::new();
    for input in form["inputs"].as_array().unwrap() {
        if input["kind"] != "secret" && input["value"] != "" {
            all.insert(
                input["name"].as_str().unwrap().into(),
                input["value"].clone(),
            );
        }
    }
    all.extend(settings.as_object().unwrap().clone());
    let body = json!({ "on": true, "settings": all });
    let r = c.put(&path).json(&body).send().await;
    (r.status().as_u16(), r.json())
}

pub async fn try_out(c: &TestClient, key: &str) -> (u16, Value) {
    let path = format!("/admin/api/plugins/{key}/try");
    let r = c.post(&path).json(&json!({})).send().await;
    (r.status().as_u16(), r.json())
}

pub async fn get(c: &TestClient, path: &str) -> (u16, Value) {
    let r = c.get(path).send().await;
    (r.status().as_u16(), r.json())
}

pub async fn databases() -> Vec<Db> {
    let mut all = vec![Db::memory()];
    if let Ok(admin) = std::env::var("HIVE_TEST_POSTGRES") {
        let name = format!("hive_{}", uuid::Uuid::new_v4().simple());
        let make = format!("CREATE DATABASE {name}");
        Db::open(&admin).run(&make, params![]).await.unwrap();
        all.push(Db::open(format!(
            "{}/{name}",
            admin.rsplit_once('/').unwrap().0
        )));
    }
    all
}

/// Run a job of a plugin now.
pub async fn run(c: &TestClient, key: &str, job: &str) -> (u16, Value) {
    let path = format!("/admin/api/plugins/{key}/run");
    let r = c.post(&path).json(&json!({ "job": job })).send().await;
    (r.status().as_u16(), r.json())
}

/// A new item in the panel.
pub async fn add(c: &TestClient, model: &str, values: Value) -> (u16, Value) {
    let path = format!("/admin/api/models/{model}/items");
    let r = c
        .post(&path)
        .json(&json!({ "values": in_text(&values) }))
        .send()
        .await;
    (r.status().as_u16(), r.json())
}

/// The panel sends every value as text, as a form does.
pub fn in_text(values: &Value) -> Value {
    let show = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let all = values.as_object().unwrap().iter();
    all.map(|(key, value)| (key.clone(), show(value).into()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}
