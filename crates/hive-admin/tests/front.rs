//! The JSON for a front of your own, who may do what, and plugins.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hive::hive_admin::plugins::{Maintenance, Redirects, Undo};
use hive::hive_admin::{
    Cell, Consent, Ctx, Event, Found, Head, Health as Doing, Job, JsonFile, Need, Plugin,
    PluginInfo, PluginState, PluginStore, Route, Screen, Setting, Settings, Widget, Wrong,
};
use hive::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, AdminModel)]
#[admin(group = "Work", icon = "check", waiting("status", "open"))]
struct Task {
    id: i64,
    title: String,
    #[admin(choices("open", "done"))]
    status: String,
    urgent: bool,
    #[admin(optional)]
    hours: Option<u8>,
    #[admin(hidden)]
    code: Option<String>,
}

type Tasks = Arc<MemoryTable<Task>>;

fn tasks() -> Tasks {
    let task = |id, title: &str, status: &str| Task {
        id,
        title: title.into(),
        status: status.into(),
        urgent: true,
        hours: Some(2),
        code: Some("hush".into()),
    };
    Arc::new(MemoryTable::new([
        task(1, "Water plants", "open"),
        task(2, "Sweep", "done"),
    ]))
}

/// A folder of its own for one test, gone afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("hive_admin_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("assets")).unwrap();
        std::fs::write(path.join("admin.html"), "<title>My front</title>").unwrap();
        std::fs::write(path.join("assets/app.js"), "let ok = 1").unwrap();
        std::fs::write(path.join("private.json"), "{}").unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Uses every ability.
struct Watcher(Seen);

impl Plugin for Watcher {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("watcher", "Watcher")
            .setting(Setting::text("code", "Code").required())
            .setting(Setting::secret("token", "Token"))
            .setting(Setting::switch("loud", "Loud"))
            .setting(Setting::number("most", "At most").min(1.0).max(9.0))
            .setting(Setting::date("until", "Until"))
            .screen("Watched")
            .try_out()
    }
    fn needs(&self) -> Vec<Need> {
        vec![
            Need::ReadsPeople,
            Need::CostsMoney,
            Need::SendsTo("Example Mail".into()),
            Need::LoadsInBrowser("*.widget.example".into()),
        ]
    }
    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        match settings.get("code") {
            "bad" => Err(Wrong::at("code", "Not this one.")),
            "worse" => Err("Not at all.".into()),
            _ => Ok(()),
        }
    }
    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        match ctx.get("code") {
            "broken" => Err(HttpError::internal("no connection")),
            code => Ok(format!("{code} works.")),
        }
    }
    async fn on_request(&self, _: &Ctx) -> Result<Option<Response>, HttpError> {
        match request().path() {
            "/watched" => Ok(Some("by a plugin".into_response())),
            "/broken" => panic!("a broken plugin"),
            _ => Ok(None),
        }
    }
    fn routes(&self) -> Vec<Route> {
        vec![Route::get("feed.xml").per_minute(3), Route::post("in")]
    }
    async fn on_route(&self, ctx: &Ctx, path: &str, req: Request) -> Reply {
        match path {
            "in" => {
                let sent: Value = req.json().await?;
                ctx.emit("review.new", &sent);
                Ok("thanks".into_response())
            }
            _ => Ok(ctx.get("code").to_string().into_response()),
        }
    }
    fn head(&self, settings: &Settings, head: &mut Head) {
        head.meta("code", settings.get("code"));
        head.script("https://not-declared.example/x.js");
        head.needs(Consent::Statistics);
        head.script("https://cdn.widget.example/s.js");
    }
    fn widget(&self, settings: &Settings) -> Option<Widget> {
        let data = json!({ "most": settings.number("most") });
        Some(Widget::new(Consent::Marketing, data))
    }
    fn jobs(&self) -> Vec<Job> {
        let hour = std::time::Duration::from_secs(3600);
        let short = std::time::Duration::from_millis(50);
        vec![
            Job::every(hour, "fetch", "Fetch reviews"),
            Job::every(hour, "slow", "Slow work").limit(short),
            Job::every(hour, "crash", "Crash"),
        ]
    }
    async fn run_job(&self, _: &Ctx, key: &str) -> Result<String, HttpError> {
        match key {
            "fetch" => {
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                self.0.lock().unwrap().push(("job".into(), json!(key)));
                Ok("12 fetched".into())
            }
            "slow" => std::future::pending().await,
            _ => panic!("a broken job"),
        }
    }
    async fn on_event(&self, ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        // Slow, to show that nobody waits for it.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        self.0.lock().unwrap().push((name.into(), data.clone()));
        if name == "echo" {
            ctx.emit("echo", data);
        }
        Ok(())
    }
    fn events(&self) -> Vec<Event> {
        vec![Event::new("review.new", "Someone wrote a review")]
    }
    fn health(&self, settings: &Settings) -> Doing {
        match settings.get("code") {
            "ill" => Doing::Warning("Reviews are a day old.".into()),
            "panic" => panic!("even that is broken"),
            _ => Doing::Ok,
        }
    }
    async fn screen(&self, ctx: &Ctx) -> Result<Screen, HttpError> {
        let rows = vec![vec![ctx.get("code").to_string()]];
        Ok(Screen::new().text("Seen:").table(["Code"], rows, "Nothing"))
    }
    async fn find_person(&self, _: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let seen = self.0.lock().unwrap();
        let about = seen.iter().filter(|(_, data)| data["email"] == email);
        Ok(about
            .map(|(_, data)| Found::new("Review", data.clone()))
            .collect())
    }
    async fn erase_person(&self, _: &Ctx, email: &str) -> Result<usize, HttpError> {
        let mut seen = self.0.lock().unwrap();
        let before = seen.len();
        seen.retain(|(_, data)| data["email"] != email);
        Ok(before - seen.len())
    }
}

/// Answers every event with the same one: with another like it, that would never end.
struct Echo(&'static str, Seen);

impl Plugin for Echo {
    fn info(&self) -> PluginInfo {
        PluginInfo::new(self.0, self.0)
    }
    async fn on_event(&self, ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        self.1.lock().unwrap().push((name.into(), data.clone()));
        ctx.emit(name, data);
        Ok(())
    }
}

fn config(folder: &Folder) -> Config {
    let file = folder.file("deep/plugins.json");
    Config::new()
        .set("DEBUG", false)
        .set("SECRET_KEY", "k")
        .set("ADMIN_PASSWORD", "hunter2")
        .set("ADMIN_PLUGINS_FILE", file.display().to_string())
}

fn app(folder: &Folder, change: impl FnOnce(Admin) -> Admin) -> (App, Tasks, Seen) {
    let (tasks, seen) = (tasks(), Seen::default());
    let panel = Admin::new()
        .title("Garden")
        .front(Front::app(folder.file("admin.html")))
        .model::<Task>(tasks.clone())
        .cell(Cell::new("report", "Report").icon("chart"))
        .plugin(Redirects::new())
        .plugin(Maintenance::new())
        .plugin(Watcher(Arc::clone(&seen)))
        .event("order.created", "Someone ordered");
    let app = App::new()
        .manual_routes()
        .config(config(folder))
        .with(Health::new())
        .with(SessionConfig::default())
        .with(change(panel))
        .get("/", || async {
            Html("<html><head><title>Site</title></HEAD><p>Hi</p>")
        })
        .get("/part", || async { Html("<p>No head here</p>") })
        .get("/order", || async {
            admin().event("order.created", &json!({ "id": 7 }));
            "ordered"
        });
    (app, tasks, seen)
}

/// Like a server: the start hooks run first.
async fn client(app: App) -> TestClient {
    let app = app.build().unwrap();
    app.start().await.unwrap();
    TestClient::new(app)
}

async fn log_in(c: &TestClient, name: &str) {
    let body = json!({ "name": name, "password": "hunter2" });
    let r = c.post("/admin/api/login").json(&body).send().await;
    r.assert_status(200);
    assert_eq!(r.json::<Value>()["user"]["name"], name);
}

async fn put(c: &TestClient, path: &str, body: Value) -> TestResponse {
    c.put(format!("/admin/api/{path}")).json(&body).send().await
}

async fn get(c: &TestClient, path: &str) -> Value {
    let r = c.get(format!("/admin/api/{path}")).send().await;
    r.assert_status(200);
    r.json()
}

#[tokio::test]
async fn the_page_of_the_project_is_sent_everywhere() {
    let folder = Folder::new("page");
    let c = client(app(&folder, |a| a).0).await;
    for path in [
        "/admin/",
        "/admin/tasks/",
        "/admin/tasks/edit?id=1",
        "/admin/_plugins/",
    ] {
        let r = c.get(path).send().await;
        r.assert_status(200);
        assert!(r.text().contains("My front"), "{path}");
        let policy = r.header("content-security-policy").unwrap();
        assert!(policy.contains("script-src 'self'") && !policy.contains("unsafe"));
        assert_eq!(r.header("cache-control"), Some("no-cache"));
    }
    let js = c.get("/admin/assets/app.js").send().await;
    assert_eq!(js.text(), "let ok = 1");
    c.get("/admin/assets/none.js")
        .send()
        .await
        .assert_status(404);
    // Other files beside the page stay private.
    for path in ["private.json", "deep/plugins.json", "../admin.html"] {
        let text = c.get(format!("/admin/{path}")).send().await.text();
        assert!(!text.contains("{}"), "{path}");
    }
    let missing = app(&folder, |a| a.front(Front::app(folder.file("x.html")))).0;
    let r = client(missing).await.get("/admin/").send().await;
    r.assert_status(500);
}

#[tokio::test]
async fn every_address_of_the_api_needs_a_login() {
    let folder = Folder::new("login");
    let (app, tasks, _) = app(&folder, |a| a);
    let c = client(app).await;
    let me = get(&c, "me").await;
    assert_eq!(
        (&me["title"], &me["user"]),
        (&json!("Garden"), &Value::Null)
    );
    for (method, path) in [
        (Method::GET, "cells"),
        (Method::GET, "models"),
        (Method::GET, "models/tasks/items"),
        (Method::POST, "models/tasks/items"),
        (Method::GET, "models/tasks/new"),
        (Method::GET, "models/tasks/item?id=1"),
        (Method::PUT, "models/tasks/item?id=1"),
        (Method::DELETE, "models/tasks/item?id=1"),
        (Method::GET, "models/tasks/delete?id=1"),
        (Method::POST, "models/tasks/delete"),
        (Method::POST, "undo/1"),
        (Method::GET, "plugins"),
        (Method::GET, "plugins/redirects"),
        (Method::PUT, "plugins/redirects"),
        (Method::GET, "screens/watcher"),
        (Method::POST, "logout"),
    ] {
        let r = c
            .request(method.clone(), format!("/admin/api/{path}"))
            .json(&json!({ "values": {}, "ids": ["1"] }))
            .send()
            .await;
        r.assert_status(401);
        assert_eq!(
            r.json::<Value>()["error"],
            "Log in first.",
            "{method} {path}"
        );
    }
    assert_eq!(tasks.items().len(), 2);
    let r = c.get("/admin/api/nothing").send().await;
    r.assert_status(404);
    assert_eq!(r.json::<Value>()["status"], 404, "JSON, not the page");

    // Wrong passwords are counted as on the static page.
    let guess = json!({ "name": "admin", "password": "x" });
    for _ in 0..10 {
        let r = c.post("/admin/api/login").json(&guess).send().await;
        r.assert_status(401);
        assert_eq!(r.json::<Value>()["error"], "Wrong name or password.");
    }
    c.post("/admin/api/login")
        .json(&guess)
        .send()
        .await
        .assert_status(429);
}

#[tokio::test]
async fn items_over_the_api() {
    let folder = Folder::new("items");
    let (app, tasks, _) = app(&folder, |a| a);
    let c = client(app).await;
    log_in(&c, "admin").await;

    let home = get(&c, "cells").await;
    let labels: Vec<&str> = home["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Tasks", "Report", "Your account", "Plugins"]);
    let task = &home["cells"][0];
    assert_eq!(
        (&task["waiting"], &task["icon"]),
        (&json!(1), &json!("check"))
    );
    assert_eq!((&home["rings"], &home["rows"]), (&json!(1), &json!(2)));

    let list = get(&c, "models/tasks/items?q=water&sort=-title&is-urgent=true").await;
    assert_eq!(
        (&list["total"], &list["rows"][0]["id"]),
        (&json!(1), &json!("1"))
    );
    assert!(!list.to_string().contains("hush"));
    assert!(!get(&c, "models").await.to_string().contains("\"code\""));

    // The same rules as a form, with what is wrong per field.
    let add = async |values: Value| {
        let body = json!({ "values": values });
        c.post("/admin/api/models/tasks/items")
            .json(&body)
            .send()
            .await
    };
    let r = add(json!({ "title": " ", "hours": "many", "status": "lost" })).await;
    r.assert_status(422);
    let problem: Value = r.json();
    assert_eq!(problem["fields"]["title"], "Fill this in.");
    assert_eq!(problem["fields"]["hours"], "Enter a whole number.");
    assert_eq!(problem["fields"]["status"], "Choose one of the options.");
    let r = add(
        json!({ "title": "Prune", "status": "open", "urgent": true, "hours": 3,
                        "id": 99, "code": "mine" }),
    )
    .await;
    assert_eq!(r.json::<Value>()["notice"], "Task “Prune” was added.");
    let added = tasks.items().last().cloned().unwrap();
    assert_eq!(
        (added.id, added.hours, added.urgent, added.code),
        (3, Some(3), true, None)
    );

    // What is left out stays.
    let r = put(
        &c,
        "models/tasks/item?id=1",
        json!({ "values": { "title": "Water" } }),
    )
    .await;
    r.assert_status(200);
    let changed = tasks.items()[0].clone();
    assert_eq!((changed.title.as_str(), changed.urgent), ("Water", true));
    assert_eq!(
        (changed.hours, changed.code.as_deref()),
        (Some(2), Some("hush"))
    );
    let r = put(
        &c,
        "models/tasks/item?id=1",
        json!({ "values": { "urgent": false, "hours": null } }),
    );
    r.await.assert_status(200);
    let changed = tasks.items()[0].clone();
    assert_eq!((changed.urgent, changed.hours), (false, None));

    let form = get(&c, "models/tasks/item?id=1").await;
    assert_eq!(form["heading"], "Water");
    let path = "/admin/api/models/tasks/item?id=2";
    c.delete(path).send().await.assert_status(200);
    c.delete(path).send().await.assert_status(404);
    let ids = json!({ "ids": ["1", "3", "77"] });
    let r = c
        .post("/admin/api/models/tasks/delete")
        .json(&ids)
        .send()
        .await;
    assert_eq!(r.json::<Value>()["notice"], "2 tasks were deleted.");
    assert!(tasks.items().is_empty());
}

#[tokio::test]
async fn other_sites_and_plain_forms_can_not_use_the_api() {
    let folder = Folder::new("csrf");
    let (app, tasks, _) = app(&folder, |a| a);
    let c = client(app).await;
    log_in(&c, "admin").await;
    let ids = json!({ "ids": ["1"] });
    let r = c
        .post("/admin/api/models/tasks/delete")
        .header("sec-fetch-site", "cross-site")
        .json(&ids);
    r.send().await.assert_status(403);
    let r = c
        .post("/admin/api/models/tasks/delete")
        .form(&[("ids", "1")]);
    r.send().await.assert_status(415);
    assert_eq!(tasks.items().len(), 2);
    c.post("/admin/api/logout").send().await.assert_status(200);
    assert_eq!(get(&c, "me").await["user"], Value::Null);
}

#[tokio::test]
async fn only_people_with_full_rights_change_plugins() {
    let folder = Folder::new("rights");
    let only_lena = |a: Admin| {
        a.login_with(|_, password| async move { Ok(password == "hunter2") })
            .full_rights(|name| async move { name == "lena" })
    };
    let c = client(app(&folder, only_lena).0).await;
    log_in(&c, "jo").await;
    let home = get(&c, "cells").await.to_string();
    assert!(!home.contains("_plugins") && home.contains("Tasks"));
    for r in [
        c.get("/admin/api/plugins").send().await,
        c.get("/admin/api/plugins/maintenance").send().await,
        put(&c, "plugins/maintenance", json!({ "on": true })).await,
    ] {
        r.assert_status(403);
    }
    c.get("/").send().await.assert_status(200);
    c.get("/admin/api/models/tasks/items")
        .send()
        .await
        .assert_status(200);

    c.clear_cookies();
    log_in(&c, "lena").await;
    let r = put(&c, "plugins/maintenance", json!({ "on": true })).await;
    r.assert_status(200);

    // The static pages have the same rule.
    let app = App::new()
        .manual_routes()
        .config(config(&folder))
        .with(SessionConfig::default())
        .with(only_lena(Admin::new().plugin(Maintenance::new())));
    let c = client(app).await;
    let form = [("name", "jo"), ("password", "hunter2")];
    c.post("/admin/login")
        .form(&form)
        .send()
        .await
        .assert_status(303);
    c.get("/admin/_plugins/").send().await.assert_status(403);
    let r = c
        .post("/admin/_plugins/maintenance")
        .form(&[("_on", "false")]);
    r.send().await.assert_status(403);
    assert!(!c.get("/admin/").send().await.text().contains("_plugins"));
}

#[tokio::test]
async fn hooks_only_run_while_a_plugin_is_on() {
    let folder = Folder::new("hooks");
    let (app, _, seen) = app(&folder, |a| a);
    let c = client(app).await;
    log_in(&c, "admin").await;
    let home = async || c.get("/").send().await.text();
    let before = home().await;
    c.get("/watched").send().await.assert_status(404);
    c.get("/order").send().await.assert_status(200);

    // It can't be switched on before it is complete, and wrong settings are not kept.
    let r = put(&c, "plugins/watcher", json!({ "on": true })).await;
    r.assert_status(422);
    assert!(
        r.text().contains("Fill this in first: Code."),
        "{}",
        r.text()
    );
    let r = put(&c, "plugins/watcher", json!({ "settings": { "code": "" } })).await;
    r.assert_status(422);
    assert_eq!(r.json::<Value>()["fields"]["code"], "Fill this in.");
    let settings = json!({ "code": "a\"><script>", "token": "very secret", "loud": true });
    let r = put(
        &c,
        "plugins/watcher",
        json!({ "on": true, "settings": settings }),
    )
    .await;
    r.assert_status(200);

    assert_eq!(c.get("/watched").send().await.text(), "by a plugin");
    let page = home().await;
    let tag = "<meta content=\"a&quot;&gt;&lt;script&gt;\" name=\"code\"></HEAD>";
    assert!(
        page.contains(tag),
        "only what is necessary and declared: {page}"
    );
    assert_eq!(c.get("/part").send().await.text(), "<p>No head here</p>");
    assert_eq!(
        get(&c, "screens/watcher").await["blocks"][0]["text"],
        "Seen:"
    );
    assert!(get(&c, "cells").await.to_string().contains("Watched"));

    // An event holds nobody up.
    let started = std::time::Instant::now();
    c.get("/order").send().await.assert_status(200);
    assert!(started.elapsed().as_millis() < 60);
    assert!(seen.lock().unwrap().is_empty());
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let expected = ("order.created".to_string(), json!({ "id": 7 }));
    assert_eq!(
        *seen.lock().unwrap(),
        [expected],
        "and not the one from before"
    );

    // A plugin that crashes breaks the site, but not the panel where it is switched off.
    c.get("/broken").send().await.assert_status(500);
    put(&c, "plugins/watcher", json!({ "on": false }))
        .await
        .assert_status(200);
    c.get("/broken").send().await.assert_status(404);
    c.get("/admin/api/screens/watcher")
        .send()
        .await
        .assert_status(404);
    assert_eq!(home().await, before);
}

#[tokio::test]
async fn secrets_stay_on_the_server() {
    let folder = Folder::new("secrets");
    let c = client(app(&folder, |a| a).0).await;
    log_in(&c, "admin").await;
    let save = async |body: Value| put(&c, "plugins/watcher", body).await;
    let token = || {
        let raw = std::fs::read_to_string(folder.file("deep/plugins.json")).unwrap();
        let all: Value = serde_json::from_str(&raw).unwrap();
        all["plugins"]["watcher"]["settings"]["token"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let r = save(json!({ "settings": { "code": "x", "token": "very secret" } })).await;
    assert!(!r.text().contains("very secret"));
    assert_eq!(token(), "very secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(folder.file("deep/plugins.json"))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        let beside = std::fs::read_dir(folder.file("deep")).unwrap().count();
        assert_eq!(beside, 1, "nothing half-written is left");
    }
    let plugin = get(&c, "plugins/watcher").await;
    assert_eq!(
        (
            &plugin["inputs"][1]["is_set"],
            &plugin["inputs"][1]["value"]
        ),
        (&json!(true), &json!(""))
    );
    assert!(!get(&c, "plugins").await.to_string().contains("very secret"));

    // Empty keeps it; removing is a choice of its own.
    save(json!({ "settings": { "code": "y", "token": "" } }))
        .await
        .assert_status(200);
    assert_eq!(token(), "very secret");
    save(json!({ "settings": { "code": "y" }, "clear": ["token"] }))
        .await
        .assert_status(200);
    assert_eq!(token(), "");
    let state = PluginState {
        on: true,
        settings: BTreeMap::from([("token".to_string(), "very secret".to_string())]),
        history: Vec::new(),
    };
    assert!(!format!("{state:?}").contains("very secret"));

    // Another start finds everything again; a file that is not JSON stops it, without quoting it.
    save(json!({ "on": true })).await.assert_status(200);
    let again = client(app(&folder, |a| a).0).await;
    assert_eq!(again.get("/watched").send().await.text(), "by a plugin");
    std::fs::write(folder.file("deep/plugins.json"), "very secret").unwrap();
    let error = JsonFile::new(folder.file("deep/plugins.json"))
        .load()
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("very secret"), "{error}");
    let broken = app(&folder, |a| a).0.build().unwrap();
    assert!(broken.start().await.is_err());
}

#[tokio::test]
async fn redirects_and_maintenance() {
    let folder = Folder::new("site");
    let c = client(app(&folder, |a| a).0).await;
    log_in(&c, "admin").await;
    let list = "/old -> /new\n/gone page -> https://example.com/x?a=1\n/admin/tasks/ -> /";
    let settings = json!({ "list": list, "kind": "Temporary (302)" });
    put(
        &c,
        "plugins/redirects",
        json!({ "on": true, "settings": settings }),
    )
    .await
    .assert_status(200);
    for (from, to) in [
        ("/old/?p=2", "/new?p=2"),
        ("/gone%20page?p=2", "https://example.com/x?a=1"),
    ] {
        let r = c.get(from).send().await;
        r.assert_status(302);
        assert_eq!(r.header("location"), Some(to));
    }
    c.post("/old").send().await.assert_status(404);
    c.get("/admin/tasks/").send().await.assert_status(200);

    let settings = json!({ "title": "Back <soon>", "message": "One\nTwo", "open": "/part\n/api/" });
    put(
        &c,
        "plugins/maintenance",
        json!({ "on": true, "settings": settings }),
    )
    .await
    .assert_status(200);
    c.get("/").send().await.assert_status(200); // whoever manages the site still sees it
    c.clear_cookies();
    let r = c.get("/").header("accept", "text/html").send().await;
    r.assert_status(503);
    assert!(r.text().contains("Back &lt;soon&gt;") && r.header("retry-after").is_some());
    let r = c.post("/anything").send().await;
    r.assert_status(503);
    assert_eq!(r.json::<Value>()["error"], "Back <soon>");
    c.get("/part").send().await.assert_status(200);
    c.get("/health").send().await.assert_status(200);
    log_in(&c, "admin").await;
    put(&c, "plugins/maintenance", json!({ "on": false }))
        .await
        .assert_status(200);
    c.clear_cookies();
    c.get("/").send().await.assert_status(200);
}

#[test]
fn mistakes_in_plugins_and_cells_are_explained() {
    let folder = Folder::new("mistakes");
    let error = |change: fn(Admin) -> Admin| {
        let app = app(&folder, change).0;
        app.build().err().expect("must not start").to_string()
    };
    assert!(error(|a| a.plugin(Redirects::new())).contains("both have the key `redirects`"));
    assert!(error(|a| a.cell(Cell::new("tasks", "Tasks"))).contains("called `tasks`"));
    assert!(error(|a| a.cell(Cell::new("A b", "X"))).contains("can't be the key"));
    let wrong = error(|a| a.cell(Cell::new("x", "X").icon("unicorn")));
    assert!(
        wrong.contains("no icon `unicorn`") && wrong.contains("cart"),
        "{wrong}"
    );
    struct Odd;
    impl Plugin for Odd {
        fn info(&self) -> PluginInfo {
            PluginInfo::new("odd", "Odd")
        }
        fn needs(&self) -> Vec<Need> {
            vec![Need::LoadsInBrowser("x.example; script-src *".into())]
        }
    }
    assert!(error(|a| a.plugin(Odd)).contains("is not a host"));
    assert!(error(|a| a.front(Front::Static)).contains("the cell `report` leads nowhere"));
}

async fn post(c: &TestClient, path: &str, body: Value) -> TestResponse {
    let r = c.post(format!("/admin/api/{path}")).json(&body);
    r.send().await
}

/// The `error` or the `notice`.
fn said(r: &TestResponse) -> String {
    let body: Value = r.json();
    let text = body["error"].as_str().or(body["notice"].as_str());
    text.unwrap_or_else(|| panic!("{body}")).to_string()
}

#[tokio::test]
async fn a_plugin_says_what_it_does() {
    let folder = Folder::new("needs");
    let c = client(app(&folder, |a| a).0).await;
    log_in(&c, "admin").await;
    let plugin = get(&c, "plugins/watcher").await;
    let needs = json!([
        "Sees data about people.",
        "Using it costs money.",
        "Sends data to Example Mail.",
        "Visitors' browsers load something from *.widget.example.",
        "Has public addresses of its own."
    ]);
    assert_eq!(plugin["needs"], needs);
    let kinds = (&plugin["inputs"][3]["kind"], &plugin["inputs"][4]["kind"]);
    assert_eq!(kinds, (&json!("number"), &json!("date")));

    let save =
        async |settings: Value| put(&c, "plugins/watcher", json!({ "settings": settings })).await;
    let r = save(json!({ "code": "x", "most": 10, "until": "2026-02-30" })).await;
    let fields = r.json::<Value>()["fields"].clone();
    assert_eq!(fields["most"], "Enter 1 to 9.");
    assert_eq!(fields["until"], "Enter a date, like 2026-12-29.");
    let r = save(json!({ "code": "bad" })).await;
    assert_eq!(r.json::<Value>()["fields"]["code"], "Not this one.");
    let r = save(json!({ "code": "worse" })).await;
    r.assert_status(422);
    assert_eq!(said(&r), "Not at all.");

    // Trying works before it is on, with what was saved.
    let r = post(&c, "plugins/watcher/try", json!({})).await;
    assert_eq!(said(&r), "Fill this in first: Code.");
    save(json!({ "code": "abc" })).await.assert_status(200);
    let r = post(&c, "plugins/watcher/try", json!({})).await;
    assert_eq!(said(&r), "Tried: abc works.");
    save(json!({ "code": "broken" })).await.assert_status(200);
    let r = post(&c, "plugins/watcher/try", json!({})).await;
    r.assert_status(422);
    assert_eq!(said(&r), "It didn't work: no connection");
    let r = post(&c, "plugins/redirects/try", json!({})).await;
    r.assert_status(404);
    let events = get(&c, "events").await.to_string();
    assert!(events.contains("Someone ordered") && events.contains("review.new"));
}

async fn switch_on(c: &TestClient, code: &str) {
    let body = json!({ "on": true, "settings": { "code": code, "most": 3 } });
    put(c, "plugins/watcher", body).await.assert_status(200);
}

#[tokio::test]
async fn jobs_of_a_plugin() {
    let folder = Folder::new("jobs");
    let (app, _, seen) = app(&folder, |a| a);
    let c = client(app).await;
    log_in(&c, "admin").await;
    let run = async |job: &str| post(&c, "plugins/watcher/run", json!({ "job": job })).await;
    run("fetch").await.assert_status(404); // it is off
    switch_on(&c, "x").await;
    let (one, two) = tokio::join!(run("fetch"), run("fetch"));
    let mut both = [said(&one), said(&two)];
    both.sort();
    assert_eq!(
        both,
        [
            "Fetch reviews: 12 fetched",
            "Fetch reviews: it runs already."
        ]
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    let r = run("slow").await;
    r.assert_status(422);
    assert!(said(&r).contains("took longer than"), "{}", said(&r));
    assert!(said(&run("crash").await).contains("a broken job"));
    assert_eq!(
        said(&run("fetch").await),
        "Fetch reviews: 12 fetched",
        "it can run again"
    );
    run("none").await.assert_status(404);

    let jobs = get(&c, "plugins/watcher").await["jobs"].clone();
    assert_eq!(
        (&jobs[0]["said"], &jobs[0]["ok"]),
        (&json!("12 fetched"), &json!(true))
    );
    assert_eq!(
        (&jobs[0]["every"], &jobs[2]["ok"]),
        (&json!("every hour"), &json!(false))
    );
}

#[tokio::test]
async fn addresses_and_data_for_the_browser() {
    let folder = Folder::new("public");
    let (app, _, seen) = app(&folder, |a| a);
    let policy = "default-src 'self'; frame-src 'none'";
    let app = app
        .with(SecurityHeaders::new().csp(policy))
        .get("/own", || async {
            let page = Html("<html><head></head></html>").into_response();
            page.header("content-security-policy", "script-src 'none'")
        });
    let c = client(app).await;
    let csp = async |path: &str| {
        let r = c.get(path).send().await;
        r.header("content-security-policy").unwrap().to_string()
    };
    c.get("/_p/watcher/feed.xml")
        .send()
        .await
        .assert_status(404);
    assert_eq!(csp("/").await, policy);
    log_in(&c, "admin").await;
    switch_on(&c, "x").await;
    let host = "https://*.widget.example";
    let opened = csp("/").await;
    assert!(
        opened.contains(&format!("script-src 'self' {host}")),
        "{opened}"
    );
    assert!(opened.contains(&format!("frame-src {host}")), "{opened}");
    assert_eq!(csp("/own").await, format!("script-src {host}"));
    assert!(
        !csp("/admin/").await.contains("widget"),
        "never for the panel"
    );

    let data: Value = c.get("/_p/browser.json").send().await.json();
    let scripts: Vec<&Value> = data["tags"].as_array().unwrap().iter().collect();
    assert_eq!(scripts.len(), 2, "without the host nobody declared: {data}");
    assert_eq!(scripts[1]["consent"], "statistics");
    assert_eq!(
        scripts[1]["attributes"]["src"],
        "https://cdn.widget.example/s.js"
    );
    let widget = json!({ "plugin": "watcher", "consent": "marketing", "data": { "most": 3.0 } });
    assert_eq!(data["widgets"], json!([widget]));

    // One turn was used while it was off.
    for status in [200, 200, 429] {
        c.get("/_p/watcher/feed.xml")
            .send()
            .await
            .assert_status(status);
    }
    let sent = json!({ "email": "a@b.example" });
    let r = c.post("/_p/watcher/in").json(&sent).send().await;
    r.assert_status(200);
    // Another server may call it, but not a page of another site.
    let r = c.post("/_p/watcher/in").json(&sent);
    let r = r.header("sec-fetch-site", "cross-site").send().await;
    r.assert_status(403);
    c.get("/_p/watcher/in").send().await.assert_status(405);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        seen.lock().unwrap().is_empty(),
        "what it sends doesn't come back to it"
    );
    put(&c, "plugins/watcher", json!({ "on": false })).await;
    assert_eq!(csp("/").await, policy);
    let r = c.post("/_p/watcher/in").json(&json!({}));
    r.send().await.assert_status(404);
}

#[tokio::test]
async fn events_do_not_go_around_for_ever() {
    let folder = Folder::new("echo");
    let log = Seen::default();
    let (one, two) = (Echo("one", Arc::clone(&log)), Echo("two", Arc::clone(&log)));
    let (app, ..) = app(&folder, |a| a.plugin(one).plugin(two));
    let c = client(app).await;
    log_in(&c, "admin").await;
    for key in ["one", "two"] {
        put(&c, &format!("plugins/{key}"), json!({ "on": true }))
            .await
            .assert_status(200);
    }
    c.get("/order").send().await.assert_status(200);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    // Both get the first; each answer goes to the other one, at most five times.
    assert_eq!(log.lock().unwrap().len(), 12);
}

#[tokio::test]
async fn warnings_are_counted() {
    let folder = Folder::new("health");
    let c = client(app(&folder, |a| a).0).await;
    log_in(&c, "admin").await;
    let waiting = async || {
        let home = get(&c, "cells").await;
        let cells = home["cells"].as_array().unwrap();
        cells.last().unwrap()["waiting"].clone()
    };
    switch_on(&c, "x").await;
    assert_eq!(waiting().await, Value::Null);
    switch_on(&c, "ill").await;
    assert_eq!(waiting().await, 1);
    put(&c, "plugins/maintenance", json!({ "on": true })).await;
    assert_eq!(waiting().await, 2);
    let store = get(&c, "plugins").await.to_string();
    assert!(store.contains("Reviews are a day old.") && store.contains("can't see the site"));
    switch_on(&c, "panic").await;
    assert_eq!(waiting().await, 2, "the panel survives it");
}

#[tokio::test]
async fn settings_can_be_put_back() {
    let folder = Folder::new("undo");
    let c = client(app(&folder, |a| a).0).await;
    log_in(&c, "admin").await;
    let save = async |code: &str, token: &str| {
        let settings = json!({ "code": code, "token": token });
        put(&c, "plugins/watcher", json!({ "settings": settings }))
            .await
            .assert_status(200);
    };
    let plugin = async || get(&c, "plugins/watcher").await;
    save("first", "secret one").await;
    assert_eq!(plugin().await["versions"], json!([]));
    save("second", "secret two").await;
    save("second", "").await; // nothing changed
    let now = plugin().await;
    assert_eq!(now["versions"].as_array().unwrap().len(), 1);
    assert_eq!(now["versions"][0]["changes"], "Code, Token");
    let id = now["versions"][0]["id"].clone();
    let r = put(&c, "plugins/watcher", json!({ "put_back": id })).await;
    assert_eq!(said(&r), "The earlier settings of Watcher are back.");
    let now = plugin().await;
    assert_eq!(now["inputs"][0]["value"], "first");
    let raw = std::fs::read_to_string(folder.file("deep/plugins.json")).unwrap();
    let raw: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(raw["plugins"]["watcher"]["settings"]["token"], "secret one");
    let r = put(&c, "plugins/watcher", json!({ "put_back": "nonsense" })).await;
    r.assert_status(422);

    for n in 0..15 {
        save(&format!("n{n}"), "").await;
    }
    put(&c, "plugins/watcher", json!({ "on": true }))
        .await
        .assert_status(200);
    let store = get(&c, "plugins").await;
    let versions = plugin().await["versions"].as_array().unwrap().len();
    assert_eq!(versions, 10);
    let log = store["log"].as_array().unwrap();
    assert_eq!(
        (&log[0]["who"], &log[0]["what"]),
        (&json!("admin"), &json!("Watcher: switched on"))
    );
    assert_eq!(log[1]["what"], "Watcher: changed Code");
    for shown in [
        store.to_string(),
        plugin().await.to_string(),
        raw["log"].to_string(),
    ] {
        assert!(!shown.contains("secret one") && !shown.contains("secret two"));
    }
    assert!(!raw["log"].to_string().contains("first"), "never values");
}

#[tokio::test]
async fn finding_and_erasing_a_person() {
    let folder = Folder::new("person");
    let (app, _, seen) = app(&folder, |a| {
        a.login_with(|_, password| async move { Ok(password == "hunter2") })
            .full_rights(|name| async move { name == "lena" })
    });
    let review = |email: &str| ("review".to_string(), json!({ "email": email, "stars": 4 }));
    seen.lock()
        .unwrap()
        .extend([review("a@b.example"), review("c@d.example")]);
    let c = client(app).await;
    log_in(&c, "jo").await;
    let who = json!({ "email": " a@b.example " });
    post(&c, "person", who.clone()).await.assert_status(403);
    post(&c, "person/erase", who.clone())
        .await
        .assert_status(403);
    c.clear_cookies();
    log_in(&c, "lena").await;

    // The plugin is off, but what it kept is still there.
    let r = post(&c, "person", who.clone()).await;
    r.assert_status(200);
    let found: Value = r.json();
    assert_eq!(found["asked"], json!(["Watcher"]));
    assert_eq!(found["found"].as_array().unwrap().len(), 1);
    assert_eq!(found["found"][0]["lines"][1], json!(["stars", "4"]));
    assert!(
        found["export_url"]
            .as_str()
            .unwrap()
            .starts_with("data:application/json")
    );
    assert_eq!(
        said(&post(&c, "person", json!({ "email": "x" })).await),
        "Enter an email address."
    );
    assert_eq!(
        said(&post(&c, "person/erase", who).await),
        "Erased 1 thing."
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    let log = get(&c, "plugins").await["log"].to_string();
    assert!(
        log.contains("Erased 1 thing about a person") && !log.contains("a@b"),
        "{log}"
    );
}

#[tokio::test]
async fn the_static_pages_of_a_plugin() {
    let folder = Folder::new("static");
    let (_, _, seen) = app(&folder, |a| a);
    let person = json!({ "email": "a@b.example", "text": "<i>nice</i>" });
    seen.lock().unwrap().push(("review".into(), person));
    let admin = Admin::new().plugin(Watcher(Arc::clone(&seen)));
    let app = App::new()
        .manual_routes()
        .config(config(&folder))
        .with(SessionConfig::default())
        .with(admin);
    let c = client(app).await;
    let send = async |path: &str, form: &[(&str, &str)]| {
        let r = c.post(format!("/admin/{path}")).form(form).send().await;
        match r.status().as_u16() {
            303 => c.get(r.header("location").unwrap()).send().await.text(),
            _ => r.text(),
        }
    };
    send("login", &[("name", "admin"), ("password", "hunter2")]).await;
    let page = send("_plugins/watcher", &[("code", "one"), ("most", "3")]).await;
    assert!(page.contains("Sees data about people.") && page.contains("were saved"));
    let page = send("_plugins/watcher", &[("code", "two"), ("most", "3")]).await;
    assert!(page.contains("Differs in: Code"), "{page}");
    let start = page.split("name=\"_put_back\" value=\"").nth(1).unwrap();
    let id = start.split('"').next().unwrap();
    let page = send("_plugins/watcher", &[("_put_back", id)]).await;
    assert!(page.contains("value=\"one\""));
    assert!(
        send("_plugins/watcher", &[("_try", "1")])
            .await
            .contains("Tried: one works.")
    );
    send("_plugins/watcher", &[("_on", "true")]).await;
    let page = send("_plugins/watcher", &[("_run", "fetch")]).await;
    assert!(page.contains("Fetch reviews: 12 fetched"));
    let page = send("_plugins/watcher", &[("_run", "crash")]).await;
    assert!(
        page.contains("Crash went wrong: panicked: a broken job"),
        "{page}"
    );

    let page = send("_person", &[("email", "a@b.example")]).await;
    assert!(page.contains("&lt;i&gt;nice") && page.contains("download=\"person.json\""));
    assert!(
        send("_person", &[("email", "z@b.example")])
            .await
            .contains("Nothing found.")
    );
    let erase = [("email", "a@b.example"), ("_erase", "true")];
    assert!(send("_person", &erase).await.contains("Erased 1 thing."));
}

/// With undo switched on, and someone logged in.
async fn with_undo(folder: &Folder) -> (TestClient, Tasks) {
    let undo = Undo::at(folder.file("history.json"));
    let (app, tasks, _) = app(folder, |a| a.plugin(undo));
    let c = client(app).await;
    log_in(&c, "admin").await;
    let on = json!({ "on": true, "settings": { "days": "30" } });
    put(&c, "plugins/undo", on).await.assert_status(200);
    (c, tasks)
}

/// The id to undo this with.
fn undo_id(r: &TestResponse) -> String {
    r.assert_status(200);
    let said: Value = r.json();
    said["undo"]
        .as_str()
        .expect("something to undo")
        .to_string()
}

async fn undo(c: &TestClient, id: &str) -> TestResponse {
    post(c, &format!("undo/{id}"), json!({})).await
}

const ONE: &str = "models/tasks/item?id=1";

fn values(title: &str, status: &str) -> Value {
    json!({ "values": { "title": title, "status": status, "urgent": true, "hours": "2" } })
}

#[tokio::test]
async fn what_people_do_can_be_undone() {
    let folder = Folder::new("undone");
    let (c, tasks) = with_undo(&folder).await;
    let start = tasks.items().clone();

    // Changing, and undoing the undoing.
    let r = put(&c, ONE, values("Water trees", "open")).await;
    let changed = undo_id(&r);
    let changed_items = tasks.items().clone();
    let r = undo(&c, &changed).await;
    assert_eq!(said(&r), "Task “Water trees” is as before.");
    assert_eq!(*tasks.items(), start);
    let again = undo_id(&r);
    undo(&c, &changed).await.assert_status(409);
    undo(&c, &again).await.assert_status(200);
    assert_eq!(*tasks.items(), changed_items);
    put(&c, ONE, values("Water plants", "open")).await;
    assert_eq!(*tasks.items(), start);

    // Saving without a change is nothing to undo.
    let r = put(&c, ONE, values("Water plants", "open")).await;
    assert_eq!(r.json::<Value>().get("undo"), None);

    // Adding.
    let r = post(&c, "models/tasks/items", values("Rake", "open")).await;
    let added = undo_id(&r);
    assert_eq!(tasks.items().len(), 3);
    let r = undo(&c, &added).await;
    assert_eq!(said(&r), "Task “Rake” is gone again.");
    assert_eq!(*tasks.items(), start);

    // Deleting more at once: everything is back, with the hidden field and the same numbers.
    let warning = get(&c, "models/tasks/delete?id=1&id=2").await["warning"].clone();
    assert_eq!(warning, "You can undo this for 30 days.");
    let r = post(&c, "models/tasks/delete", json!({ "ids": ["1", "2"] })).await;
    let deleted = undo_id(&r);
    assert!(tasks.items().is_empty());
    let r = undo(&c, &deleted).await;
    assert_eq!(said(&r), "2 tasks are back.");
    let mut back = tasks.items().clone();
    back.sort_by_key(|task| task.id);
    assert_eq!(back, start);

    undo(&c, "nothing").await.assert_status(404);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = std::fs::metadata(folder.file("history.json")).unwrap();
        assert_eq!(file.permissions().mode() & 0o077, 0, "only for the app");
    }
}

#[tokio::test]
async fn undo_never_throws_later_work_away() {
    let folder = Folder::new("undo_later");
    let (c, tasks) = with_undo(&folder).await;
    let title = undo_id(&put(&c, ONE, values("Water trees", "open")).await);
    let status = undo_id(&put(&c, ONE, values("Water trees", "done")).await);
    // Another field changed since then: that stays.
    undo(&c, &title).await.assert_status(200);
    {
        let task = tasks.items()[0].clone();
        assert_eq!((&*task.title, &*task.status), ("Water plants", "done"));
    }
    // The same field changed since then.
    put(&c, ONE, values("Water plants", "open"))
        .await
        .assert_status(200);
    put(&c, ONE, values("Other", "open"))
        .await
        .assert_status(200);
    let r = undo(&c, &status).await;
    r.assert_status(409);
    assert!(
        r.text().contains("was changed again after that"),
        "{}",
        r.text()
    );
    assert_eq!(tasks.items()[0].title, "Other");

    // Added and then changed: undoing would delete that change too.
    let added = undo_id(&post(&c, "models/tasks/items", values("Rake", "open")).await);
    let id = tasks.items().last().unwrap().id;
    let path = format!("models/tasks/item?id={id}");
    put(&c, &path, values("Rake leaves", "open"))
        .await
        .assert_status(200);
    undo(&c, &added).await.assert_status(409);
    assert_eq!(tasks.items().len(), 3);

    // Changed and then deleted.
    let gone = undo_id(&put(&c, &path, values("Rake", "open")).await);
    let body = json!({ "ids": [id.to_string()] });
    post(&c, "models/tasks/delete", body)
        .await
        .assert_status(200);
    undo(&c, &gone).await.assert_status(409);

    // Two people press the button at the same moment.
    let id = undo_id(&put(&c, ONE, values("Twice", "open")).await);
    let (a, b) = tokio::join!(undo(&c, &id), undo(&c, &id));
    let mut both = [a.status().as_u16(), b.status().as_u16()];
    both.sort_unstable();
    assert_eq!(both, [200, 409]);
}

#[tokio::test]
async fn the_history_shows_who_did_what() {
    let folder = Folder::new("history");
    let (c, tasks) = with_undo(&folder).await;
    put(&c, ONE, values("<b>Bold</b>", "done"))
        .await
        .assert_status(200);
    post(&c, "models/tasks/delete", json!({ "ids": ["2"] }))
        .await
        .assert_status(200);
    let page = async |query: &str| -> String {
        let r = c
            .get(format!("/admin/_tool/undo/history{query}"))
            .send()
            .await;
        r.assert_status(200);
        r.text()
    };
    let all = page("").await;
    assert!(all.contains("Task changed: <b>&lt;b&gt;Bold&lt;"), "{all}");
    assert!(all.contains("Status: open → done") && all.contains("Task deleted: <b>Sweep</b>"));
    assert!(all.contains("<td>admin</td>") && !all.contains("hush"));
    let found = page("?q=sweep").await;
    assert!(found.contains("Sweep") && !found.contains("Bold"));
    assert!(page("?q=%3Cscript%3E").await.contains("Nothing found."));

    // The button in the list, as a plain form.
    let (_, id) = found.split_once("name=\"id\" value=\"").unwrap();
    let id = id.split_once('"').unwrap().0;
    let path = "/admin/_tool/undo/history?q=sweep";
    let r = c.post(path).form(&[("id", id)]).send().await;
    r.assert_status(200);
    assert!(r.text().contains("Task “Sweep” is back.") && r.text().contains("Undone by admin"));
    assert_eq!(tasks.items().len(), 2);
    let r = c.post(path).form(&[("id", id)]).send().await;
    r.assert_status(409);
    let other = c.post(path).header("origin", "https://evil.example");
    let r = other.form(&[("id", id)]).send().await;
    assert!(r.status().is_client_error());

    // Without a login there is nothing to read.
    c.post("/admin/api/logout").json(&json!({})).send().await;
    let r = c.get("/admin/_tool/undo/history").send().await;
    assert!(!r.text().contains("Sweep"));
}

#[tokio::test]
async fn nothing_is_kept_while_undo_is_off() {
    let folder = Folder::new("undo_off");
    let (c, _) = with_undo(&folder).await;
    let id = undo_id(&put(&c, ONE, values("On", "open")).await);
    let off = json!({ "on": false });
    put(&c, "plugins/undo", off).await.assert_status(200);
    let before = std::fs::read_to_string(folder.file("history.json")).unwrap();
    let r = put(&c, ONE, values("Off", "open")).await;
    r.assert_status(200);
    assert_eq!(r.json::<Value>().get("undo"), None);
    let warning = get(&c, "models/tasks/delete?id=1").await["warning"].clone();
    assert_eq!(warning, "This can't be undone.");
    undo(&c, &id).await.assert_status(404);
    let after = std::fs::read_to_string(folder.file("history.json")).unwrap();
    assert_eq!(before, after);
}
