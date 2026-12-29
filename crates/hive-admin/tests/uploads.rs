//! Plugins that people upload: nothing runs before someone says yes, and then only that file.

use std::path::PathBuf;
use std::time::Duration;

use hive::hive_admin::plugins::Redirects;
use hive::hive_admin::{JsonFile, Uploads};
use hive::prelude::*;
use serde_json::Value;

/// A plugin written by hand. Whatever it is asked, it first asks `question` itself, and then
/// answers `answer`.
fn plugin(about: Value, question: Value, answer: Value) -> Vec<u8> {
    let mut all = json!({ "hive": 1, "key": "stock", "name": "Stock", "version": "1.0" });
    for (key, value) in about.as_object().unwrap() {
        all[key] = value.clone();
    }
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    let (question, answer) = (question.to_string(), answer.to_string());
    let code = format!(
        r#"(module
        (import "hive" "ask" (func $ask (param i32 i32) (result i32)))
        (import "hive" "answer" (func $answer (param i32 i32)))
        (memory (export "memory") 2)
        (data (i32.const 0) "{}") (data (i32.const 65536) "{}")
        (func (export "hive_call") (param i32)
            (drop (call $ask (i32.const 0) (i32.const {})))
            (call $answer (i32.const 65536) (i32.const {}))))"#,
        quoted(&question),
        quoted(&answer),
        question.len(),
        answer.len()
    );
    let mut file = wat::parse_str(code).unwrap();
    let mut inside = vec![11];
    inside.extend_from_slice(b"hive-plugin");
    inside.extend_from_slice(all.to_string().as_bytes());
    file.push(0);
    let mut length = inside.len();
    while length > 127 {
        file.push((length as u8 & 127) | 128);
        length >>= 7;
    }
    file.push(length as u8);
    file.extend(inside);
    file
}

/// Keeps who ordered last, and shows a page.
fn stock(more: Value) -> Vec<u8> {
    let mut about = json!({
        "about": "Counts <b>what</b> is left",
        "screen": "Stock",
        "events": ["order.*"],
        "jobs": [{ "key": "count", "label": "Count", "every": 3600 }],
        "routes": [
            { "method": "GET", "path": "feed/all.json", "per_minute": 3 },
            { "method": "POST", "path": "in" },
        ],
    });
    for (key, value) in more.as_object().unwrap() {
        about[key] = value.clone();
    }
    let keep = json!({ "do": "set", "name": "last", "value": { "by": "ada@example.com" } });
    let page = json!({ "status": 201, "kind": "text/html", "body": "<script>1</script>" });
    plugin(about, keep, json!({ "ok": page }))
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("hive_uploads_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }

    /// The names of what is in the folder for uploads.
    fn files(&self) -> Vec<String> {
        let Ok(files) = std::fs::read_dir(self.0.join("plugins")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = files
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn start(&self, front: Front) -> TestClient {
        let admin = Admin::new()
            .front(front)
            .plugin(Redirects::new())
            .plugin_store(JsonFile::new(self.0.join("plugins.json")))
            .uploads(Uploads::new(self.0.join("plugins")))
            .login_with(|_, password| async move { Ok(password == "good") })
            .full_rights(|name| async move { name == "rosa" });
        let config = Config::new().set("DEBUG", false).set("SECRET_KEY", "k");
        let app = App::new()
            .config(config)
            .with(SessionConfig::default())
            .with(admin)
            .get("/order", order);
        TestClient::from_app(app)
    }

    async fn log_in(&self, name: &str) -> TestClient {
        let c = self.start(Front::app("/nonexistent/admin.html"));
        let body = json!({ "name": name, "password": "good" });
        c.post("/admin/api/login")
            .json(&body)
            .send()
            .await
            .assert_status(200);
        c
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn order() -> &'static str {
    admin().event("order.created", &json!({ "total": 5 }));
    "ok"
}

async fn upload(c: &TestClient, file: Vec<u8>) -> (u16, Value) {
    let sent = c.post("/admin/api/uploads").body(file).send().await;
    (sent.status().as_u16(), sent.json())
}

async fn waiting(c: &TestClient) -> Vec<Value> {
    let store: Value = c.get("/admin/api/plugins").send().await.json();
    store["uploads"]["waiting"].as_array().unwrap().clone()
}

/// Upload it, say yes, and switch it on.
async fn install(c: &TestClient, file: Vec<u8>) {
    let (status, said) = upload(c, file).await;
    assert_eq!(status, 200, "{said}");
    let id = waiting(c).await[0]["id"].as_str().unwrap().to_string();
    let url = format!("/admin/api/uploads/{id}");
    let said = c.post(&url).json(&json!({ "yes": true })).send().await;
    assert_eq!(
        said.assert_status(200).json::<Value>()["url"],
        "/admin/_plugins/stock"
    );
    let on = c
        .put("/admin/api/plugins/stock")
        .json(&json!({ "on": true }));
    on.send().await.assert_status(200);
}

#[tokio::test]
async fn nothing_runs_before_someone_says_yes() {
    let folder = Folder::new("yes");
    let c = folder.log_in("rosa").await;
    let (status, _) = upload(&c, stock(json!({}))).await;
    assert_eq!(status, 200);

    let all = waiting(&c).await;
    let one = &all[0];
    assert_eq!(
        (&one["name"], &one["who"]),
        (&json!("Stock"), &json!("rosa"))
    );
    let asks: Vec<&str> = one["asks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["text"].as_str().unwrap())
        .collect();
    assert_eq!(asks[0], "Sees data about people.");
    assert!(asks.contains(&"Answers everyone at GET /_p/stock/feed/all.json."));
    let cells: Value = c.get("/admin/api/cells").send().await.json();
    assert_eq!(cells["waiting"], 1, "someone should look at it");

    c.get("/order").send().await.assert_status(200);
    c.get("/_p/stock/feed/all.json")
        .send()
        .await
        .assert_status(404);
    c.get("/admin/api/plugins/stock")
        .send()
        .await
        .assert_status(404);
    let on = c
        .put("/admin/api/plugins/stock")
        .json(&json!({ "on": true }));
    on.send().await.assert_status(404);
    // Saying yes is about one file, not about whatever waits at that moment.
    let other = format!("/admin/api/uploads/{}", "0".repeat(64));
    let yes = json!({ "yes": true });
    c.post(&other).json(&yes).send().await.assert_status(409);
    assert_eq!(folder.files().len(), 1);

    let url = format!("/admin/api/uploads/{}", one["id"].as_str().unwrap());
    c.post(&url)
        .json(&json!({ "yes": false }))
        .send()
        .await
        .assert_status(200);
    assert!(waiting(&c).await.is_empty() && folder.files().is_empty());
    c.post(&url).json(&yes).send().await.assert_status(409);
}

#[tokio::test]
async fn it_works_like_other_plugins() {
    let folder = Folder::new("works");
    let c = folder.log_in("rosa").await;
    install(&c, stock(json!({}))).await;

    let page = c.get("/_p/stock/feed/all.json").send().await;
    page.assert_status(201);
    assert_eq!(page.text(), "<script>1</script>");
    let policy = page.header("content-security-policy").unwrap();
    assert!(
        policy.starts_with("sandbox; default-src 'none'"),
        "{policy}"
    );
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    c.post("/_p/stock/in")
        .body("x")
        .send()
        .await
        .assert_status(201);
    c.get("/_p/stock/in").send().await.assert_status(404);
    c.get("/_p/stock/other").send().await.assert_status(404);
    c.post("/_p/stock/in")
        .body(vec![b'a'; 300_000])
        .send()
        .await
        .assert_status(413);
    c.get("/_p/stock/feed/all.json")
        .send()
        .await
        .assert_status(201);
    c.get("/_p/stock/feed/all.json")
        .send()
        .await
        .assert_status(201);
    let often = c.get("/_p/stock/feed/all.json").send().await;
    often.assert_status(429);
    assert_eq!(often.header("retry-after"), Some("20"));

    let job = json!({ "job": "count" });
    c.post("/admin/api/plugins/stock/run")
        .json(&job)
        .send()
        .await
        .assert_status(200);
    // Found by the app itself; the plugin doesn't have to say so.
    let who = json!({ "email": "ada@example.com" });
    let found: Value = c.post("/admin/api/person").json(&who).send().await.json();
    assert_eq!(found["found"][0]["what"], "last");
    c.post("/admin/api/person/erase")
        .json(&who)
        .send()
        .await
        .assert_status(200);
    let kept = std::fs::read_to_string(folder.0.join("plugins/stock.json")).unwrap();
    assert_eq!(kept, "{}");

    // An event makes it keep that again, in the background.
    c.get("/order").send().await.assert_status(200);
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let kept = std::fs::read_to_string(folder.0.join("plugins/stock.json")).unwrap();
        if kept.contains("ada@example.com") {
            break;
        }
    }
    let found: Value = c.post("/admin/api/person").json(&who).send().await.json();
    assert_eq!(
        found["found"][0]["lines"][0],
        json!(["by", "ada@example.com"])
    );

    // Its screen is not a list of blocks, and that is only a problem of that screen.
    c.get("/admin/api/screens/stock")
        .send()
        .await
        .assert_status(500);
    c.get("/admin/api/plugins").send().await.assert_status(200);
    c.put("/admin/api/plugins/stock")
        .json(&json!({ "on": false }))
        .send()
        .await
        .assert_status(200);
    c.post("/_p/stock/in")
        .body("x")
        .send()
        .await
        .assert_status(404);
}

#[tokio::test]
async fn a_new_version_shows_what_is_new() {
    let folder = Folder::new("version");
    let c = folder.log_in("rosa").await;
    install(&c, stock(json!({}))).await;
    let first = folder.files();
    let more = stock(json!({ "version": "2.0", "hosts": ["api.example.com"] }));
    upload(&c, more.clone()).await;
    let (status, said) = upload(&c, more).await;
    assert_eq!(
        (status, &said["error"]),
        (422, &json!("This same file is here already."))
    );

    let new = waiting(&c).await[0].clone();
    assert_eq!(new["replaces"], "1.0");
    let asks = new["asks"].as_array().unwrap();
    let news: Vec<&Value> = asks.iter().filter(|a| a["new"] == true).collect();
    assert_eq!(
        news,
        [&json!({ "text": "Sends data to api.example.com.", "new": true })]
    );
    // The old one goes on until someone says yes.
    let about: Value = c.get("/admin/api/plugins/stock").send().await.json();
    assert_eq!(
        (&about["uploaded"]["version"], &about["on"]),
        (&json!("1.0"), &json!(true))
    );

    let url = format!("/admin/api/uploads/{}", new["id"].as_str().unwrap());
    c.post(&url)
        .json(&json!({ "yes": true }))
        .send()
        .await
        .assert_status(200);
    let about: Value = c.get("/admin/api/plugins/stock").send().await.json();
    assert_eq!(
        (&about["uploaded"]["version"], &about["on"]),
        (&json!("2.0"), &json!(true))
    );
    let now = folder.files();
    assert!(
        now.len() == 1 && now != first,
        "the old file is gone: {now:?}"
    );

    c.post("/admin/api/plugins/stock/run")
        .json(&json!({ "job": "count" }))
        .send()
        .await;
    assert_eq!(folder.files().len(), 2);
    c.delete("/admin/api/plugins/stock")
        .send()
        .await
        .assert_status(200);
    assert!(folder.files().is_empty(), "with what it kept");
    c.get("/admin/api/plugins/stock")
        .send()
        .await
        .assert_status(404);
    c.delete("/admin/api/plugins/redirects")
        .send()
        .await
        .assert_status(404);
}

#[tokio::test]
async fn after_a_restart() {
    let folder = Folder::new("restart");
    let c = folder.log_in("rosa").await;
    install(&c, stock(json!({}))).await;
    drop(c);
    let c = folder.log_in("rosa").await;
    c.post("/_p/stock/in")
        .body("x")
        .send()
        .await
        .assert_status(201);
    drop(c);

    // Someone puts another file in its place, which was never looked at.
    let file = folder
        .files()
        .into_iter()
        .find(|f| f.ends_with(".wasm"))
        .unwrap();
    let other = stock(json!({ "events": ["*"] }));
    std::fs::write(folder.0.join("plugins").join(file), other).unwrap();
    let c = folder.log_in("rosa").await;
    c.post("/_p/stock/in")
        .body("x")
        .send()
        .await
        .assert_status(404);
    let store: Value = c.get("/admin/api/plugins").send().await.json();
    let broken = &store["uploads"]["broken"][0];
    assert_eq!(
        (&broken["key"], &broken["name"]),
        (&json!("stock"), &json!("Stock"))
    );
    assert!(broken["why"].as_str().unwrap().contains("was changed"));
    c.delete("/admin/api/plugins/stock")
        .send()
        .await
        .assert_status(200);
    assert!(folder.files().is_empty());
}

#[tokio::test]
async fn who_may_and_what_is_refused() {
    let folder = Folder::new("who");
    let c = folder.log_in("sam").await;
    assert_eq!(upload(&c, stock(json!({}))).await.0, 403);
    let yes = json!({ "yes": true });
    c.post("/admin/api/uploads/x")
        .json(&yes)
        .send()
        .await
        .assert_status(403);
    c.delete("/admin/api/plugins/stock")
        .send()
        .await
        .assert_status(403);

    let c = folder.log_in("rosa").await;
    let from = c
        .post("/admin/api/uploads")
        .header("origin", "https://evil.test");
    from.body(stock(json!({}))).send().await.assert_status(403);
    for (file, why) in [
        (Vec::new(), "Choose a file"),
        (b"PK\x03\x04".to_vec(), "not a plugin"),
        (vec![0; 5_000_000], "larger than 4.2 MB"),
        (stock(json!({ "key": "redirects" })), "called `redirects`"),
        (stock(json!({ "key": "login" })), "called `login`"),
        (stock(json!({ "wants": "all" })), "unknown field"),
    ] {
        let (status, said) = upload(&c, file).await;
        let said = said["error"].as_str().unwrap();
        assert!(status == 422 && said.contains(why), "{why}: {said}");
    }
    assert!(folder.files().is_empty());
    for n in 0..10 {
        let key = format!("p{n}");
        assert_eq!(upload(&c, stock(json!({ "key": key }))).await.0, 200);
    }
    assert_eq!(upload(&c, stock(json!({}))).await.0, 422, "too many wait");
    assert_eq!(
        upload(&c, stock(json!({ "key": "p3", "version": "2" })))
            .await
            .0,
        200
    );
    assert_eq!(folder.files().len(), 10, "in place of the other p3");
}

#[tokio::test]
async fn the_same_without_javascript() {
    let folder = Folder::new("static");
    let c = folder.start(Front::Static);
    let login = [("name", "rosa"), ("password", "good")];
    c.post("/admin/login")
        .form(&login)
        .send()
        .await
        .assert_status(303);
    // Where the forms on the page go to.
    let goes_to = |page: &str, after: &str| {
        let (_, rest) = page.split_once(after).unwrap();
        let (_, rest) = rest.split_once("action=\"").unwrap();
        rest.split_once('"').unwrap().0.replace("&#x2f;", "/")
    };
    let page = c.get("/admin/_plugins/").send().await.text();
    let to = goes_to(&page, "Upload a plugin");
    let send = |file: Vec<u8>| {
        let sent = c.post(&to);
        async move {
            sent.multipart(&[], &[("file", "stock.wasm", &file)])
                .send()
                .await
        }
    };
    let refused = send(b"no".to_vec()).await;
    refused.assert_status(422);
    assert!(refused.text().contains("This is not a plugin"));
    send(stock(json!({}))).await.assert_status(303);

    let page = c.get("/admin/_plugins/").send().await.text();
    assert!(
        page.contains("Counts &lt;b&gt;what&lt;"),
        "its texts are only text"
    );
    assert!(page.contains("Answers everyone at GET"));
    let sent = c
        .post(goes_to(&page, "What it asks for"))
        .form(&[("yes", "true")])
        .send()
        .await;
    sent.assert_status(303);
    assert_eq!(sent.header("location"), Some("/admin/_plugins/stock"));
    let page = c.get("/admin/_plugins/stock").send().await.text();
    assert!(page.contains("Stock is installed") && page.contains("rosa said yes to it"));
    c.post("/admin/_plugins/stock")
        .form(&[("_on", "true")])
        .send()
        .await
        .assert_status(303);
    c.post("/_p/stock/in")
        .body("x")
        .send()
        .await
        .assert_status(201);
    c.post(goes_to(&page, "Remove this plugin"))
        .send()
        .await
        .assert_status(303);
    assert!(folder.files().is_empty());
}

/// With a real plugin, made with `hive-plugin`: the file of `examples/uploaded-plugin`.
/// `HIVE_TEST_PLUGIN` says where it is; without it there is nothing to test.
#[tokio::test]
async fn the_example_works() {
    let Some(file) = std::env::var_os("HIVE_TEST_PLUGIN") else {
        eprintln!("skipped: HIVE_TEST_PLUGIN is not set");
        return;
    };
    let folder = Folder::new("example");
    let c = folder.log_in("rosa").await;
    let (status, said) = upload(&c, std::fs::read(file).unwrap()).await;
    assert_eq!(status, 200, "{said}");
    let one = waiting(&c).await[0].clone();
    let yes = c.post(format!(
        "/admin/api/uploads/{}",
        one["id"].as_str().unwrap()
    ));
    yes.json(&json!({ "yes": true }))
        .send()
        .await
        .assert_status(200);
    let settings = json!({ "url": "https://chat.invalid/in", "above": "100" });
    let on = c
        .put("/admin/api/plugins/signal")
        .json(&json!({ "on": true, "settings": settings }));
    on.send().await.assert_status(200);

    c.get("/order").send().await.assert_status(200);
    let mut seen = Value::Null;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Its limit is 30 a minute, so this looks at the screen instead.
        seen = c.get("/admin/api/screens/signal").send().await.json();
        if seen["blocks"][0]["rows"][0][1] == "1" {
            break;
        }
    }
    assert_eq!(seen["blocks"][0]["rows"][0][1], "1", "{seen}");
    let page = c.get("/_p/signal/today.json").send().await;
    page.assert_status(200);
    assert_eq!(page.header("cache-control"), Some("public, max-age=60"));
    assert_eq!(page.json::<Value>(), json!({ "orders": 1.0 }));

    let job = c
        .post("/admin/api/plugins/signal/run")
        .json(&json!({ "job": "tidy" }));
    let job = job.send().await;
    assert!(job.text().contains("0 days forgotten."), "{}", job.text());
    let tried = c
        .post("/admin/api/plugins/signal/try")
        .json(&json!({}))
        .send()
        .await;
    let said = tried.text();
    assert!(tried.status() == 422 && !said.contains("crash"), "{said}");
}
