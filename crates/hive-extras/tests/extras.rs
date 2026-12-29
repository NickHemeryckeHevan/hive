//! The plugins in a whole app, through their addresses. Forms on SQLite and, with
//! HIVE_TEST_POSTGRES, on Postgres. The storage service is pretended.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hive::hive_admin::{Ctx, Front, JsonFile, Plugin, PluginInfo};
use hive::hive_extras::backup::Call;
use hive::hive_extras::{Backup, Form, Forms, Seo, SitePage, open_backup};
use hive::prelude::*;
use serde_json::Value;

fn folder() -> PathBuf {
    let name = format!("hive-extras-{}", uuid::Uuid::new_v4().simple());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir(&folder).unwrap();
    folder
}

/// An app with this panel, and someone who is logged in to it.
async fn app(admin: Admin, build: impl FnOnce(App) -> App) -> TestClient {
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

async fn switch_on(c: &TestClient, key: &str, settings: Value) -> (u16, Value) {
    let body = json!({ "on": true, "settings": settings });
    let path = format!("/admin/api/plugins/{key}");
    let r = c.put(&path).json(&body).send().await;
    (r.status().as_u16(), r.json())
}

async fn try_out(c: &TestClient, key: &str) -> (u16, Value) {
    let path = format!("/admin/api/plugins/{key}/try");
    let r = c.post(&path).json(&json!({})).send().await;
    (r.status().as_u16(), r.json())
}

async fn get(c: &TestClient, path: &str) -> (u16, Value) {
    let r = c.get(path).send().await;
    (r.status().as_u16(), r.json())
}

// --- forms ---

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<Value>>>);

impl Plugin for Listener {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("listener", "Listener")
    }

    async fn on_event(&self, _ctx: &Ctx, name: &str, data: &Value) -> Result<(), HttpError> {
        assert_eq!(name, "form.sent");
        self.0.lock().unwrap().push(data.clone());
        Ok(())
    }
}

fn contact() -> Form {
    Form {
        key: "contact".into(),
        name: "Contact".into(),
        questions:
            "Your name\nEmail (email)\nMessage (long)\nTopic (choice, optional): Order, Other"
                .into(),
        ..Form::default()
    }
}

async fn databases() -> Vec<Db> {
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

async fn send(c: &TestClient, body: Value) -> (u16, Value) {
    let r = c.post("/_p/form/send?key=contact").json(&body).send().await;
    (r.status().as_u16(), r.json())
}

#[tokio::test]
async fn a_form_from_question_to_answer() {
    for db in databases().await {
        let heard = Listener::default();
        let forms = Forms::new(db.clone()).start_with([contact()]);
        let admin = forms.panel(Admin::new()).plugin(heard.clone());
        let c = app(admin, |app| app.with(db.clone())).await;
        assert_eq!(
            get(&c, "/_p/form/form?key=contact").await.0,
            404,
            "it is off"
        );
        assert_eq!(switch_on(&c, "form", json!({})).await.0, 200);
        assert_eq!(switch_on(&c, "listener", json!({})).await.0, 200);

        let (status, form) = get(&c, "/_p/form/form?key=contact").await;
        assert_eq!(status, 200);
        assert_eq!(
            form["questions"][1],
            json!({ "name": "email", "label": "Email",
            "kind": "email", "optional": false })
        );
        assert_eq!(form["questions"][3]["choices"], json!(["Order", "Other"]));
        assert_eq!(get(&c, "/_p/form/form?key=nothing").await.0, 404);

        // Its design, which people make on a page inside the panel.
        assert_eq!(form["design"], Value::Null);
        let (_, screen) = get(&c, "/admin/api/screens/form").await;
        let page = "/admin/_tool/form/design";
        assert_eq!(screen["blocks"][0]["url"], page);
        let r = c.get(page).send().await;
        r.assert_status(200);
        assert!(r.text().contains("designer.js"));
        assert_eq!(r.header("x-frame-options"), Some("SAMEORIGIN"));
        let policy = r.header("content-security-policy").unwrap();
        assert!(policy.contains("frame-ancestors 'self'") && !policy.contains("unsafe"));
        let save = async |key: &str, design: Value| {
            let body = json!({ "key": key, "design": design });
            let r = c.post("/admin/_tool/form/save").json(&body).send().await;
            (r.status().as_u16(), r.json::<Value>())
        };
        let design = json!({ "blocks": [{ "kind": "field", "name": "email", "width": "half" },
            { "kind": "button", "text": "Go" }], "style": { "button": { "round": 20 } }, "css": "" });
        for text in ["Ask", "Go"] {
            let mut design = design.clone();
            design["blocks"][1]["text"] = text.into();
            assert_eq!(save("contact", design).await.0, 200);
        }
        assert_eq!(save("nothing", design.clone()).await.0, 404);
        let (status, said) = save("contact", json!({ "css": "} body { }" })).await;
        assert_eq!(status, 400);
        assert_eq!(said["error"], "There is a } too many in the CSS.");
        let (_, form) = get(&c, "/_p/form/form?key=contact").await;
        assert_eq!(form["design"], design, "the last good one");
        assert_eq!(
            get(&c, "/admin/_tool/form/forms").await.1[0]["design"],
            design
        );
        let stranger = TestClient::new(c.app().clone());
        for path in ["design", "forms", "form.js"] {
            let r = stranger
                .get(format!("/admin/_tool/form/{path}"))
                .send()
                .await;
            r.assert_status(401);
        }
        stranger
            .get("/_p/form/form.js")
            .send()
            .await
            .assert_status(200);

        let (status, said) = send(&c, json!({ "email": "rosa", "your-name": "Rosa" })).await;
        assert_eq!(status, 422);
        assert_eq!(said["fields"]["email"], "is not a valid email address");
        assert_eq!(said["fields"]["message"], "is required");

        let mut good = json!({ "your-name": "Rosa", "email": "Rosa_B@a.example",
            "message": "Two lines\nof 100% text" });
        let (status, said) = send(&c, good.clone()).await;
        assert_eq!(
            (status, said["thanks"].as_str()),
            (200, Some("Thank you! We got your message."))
        );
        good["email"] = json!("rosaxb@a.example");
        assert_eq!(send(&c, good.clone()).await.0, 200);
        // A program that fills in everything hears the same, but nothing is kept.
        good[form["trap"].as_str().unwrap()] = json!("https://spam.example");
        assert_eq!(send(&c, good).await.0, 200);

        let (_, list) = get(&c, "/admin/api/models/answers/items").await;
        assert_eq!(list["total"], 2, "{list}");
        let find = |text: &str| format!("/admin/api/models/answers/items?q={text}");
        assert_eq!(get(&c, &find("100%25")).await.1["total"], 2);
        assert_eq!(get(&c, &find("rosa_b")).await.1["total"], 1);
        let count = "SELECT COUNT(*) FROM form_answers";

        // The events come in the background.
        for _ in 0..100 {
            if heard.0.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let events = heard.0.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert!(events[0]["form"] == "contact" && !events[0].to_string().contains("Rosa"));

        // `_` is not just any letter.
        let person = json!({ "email": "rosa_b@a.example" });
        let r = c.post("/admin/api/person").json(&person).send().await;
        let found: Value = r.json();
        assert!(found.to_string().contains("Two lines"), "{found}");
        assert!(!found.to_string().contains("rosaxb"), "{found}");

        // Old answers go, new ones stay.
        let old = "UPDATE form_answers SET sent = sent - 366 * 86400 WHERE id = 1";
        db.run(old, params![]).await.unwrap();
        let r = c
            .post("/admin/api/plugins/form/run")
            .json(&json!({ "job": "old" }));
        let r = r.send().await;
        r.assert_status(200);
        assert_eq!(db.value::<i64>(count, params![]).await.unwrap(), 1);

        // A form goes with its answers.
        let r = c
            .post("/admin/api/models/forms/delete")
            .json(&json!({ "ids": ["contact"] }));
        r.send().await.assert_status(200);
        assert_eq!(db.value::<i64>(count, params![]).await.unwrap(), 0);
        assert_eq!(get(&c, "/_p/form/form?key=contact").await.0, 404);
    }
}

#[test]
#[should_panic(expected = "form `contact`: Line 1: write the choices")]
fn a_wrong_form_is_told_at_the_start() {
    let questions = "Topic (choice)".into();
    let _ = Forms::new(Db::memory()).start_with([Form {
        questions,
        ..contact()
    }]);
}

// --- SEO ---

fn page(title: &str, more: &str) -> Html<String> {
    Html(format!(
        "<html lang=en><head><title>{title}</title></head><body><h1>{title}</h1>{more}</body></html>"
    ))
}

#[tokio::test]
async fn search_engines() {
    let seo = Seo::new().pages(|| async {
        let article = SitePage::new("/articles/7?a=1&b=2").changed("2026-12-29");
        Ok(vec![
            article,
            SitePage::new("/gone"),
            SitePage::new("not a path"),
        ])
    });
    let build = |app: App| {
        // The daily look must not run into this.
        app.with(RateLimit::per_minute(1).path("/articles"))
            .add_route("/", vec![Method::GET], "home", || async {
            page(
                "Ferns",
                "<a href='/about#us'>us</a><a href=/lost>x</a><a href='https://b.example'>b</a>",
            )
        })
        .add_route("/about", vec![Method::GET], "about", || async {
            page("About us", "<img src=a.png>")
        })
        .add_route("/articles/7", vec![Method::GET], "seven", || async {
            page("Seven", "")
        })
    };
    let c = app(Admin::new().plugin(seo), build).await;
    assert_eq!(c.get("/robots.txt").send().await.status(), 404, "it is off");

    let (status, said) = switch_on(&c, "seo", json!({ "site": "ferns.example" })).await;
    assert_eq!(status, 422, "{said}");
    let mut settings = json!({ "site": "https://ferns.example/", "canonical": "true",
        "name": "Ferns & moss", "image": "/shop.jpg",
        "pages": "/ | All about \"ferns\"\n/about | Who we are | https://img.example/us.jpg" });
    let (status, said) = switch_on(&c, "seo", settings.clone()).await;
    assert_eq!(status, 200, "{said}");

    let robots = c.get("/robots.txt").send().await.text();
    assert!(
        robots.contains("Sitemap: https://ferns.example/sitemap.xml"),
        "{robots}"
    );
    let r = c.get("/sitemap.xml").send().await;
    assert_eq!(
        r.headers()["content-type"],
        "application/xml; charset=utf-8"
    );
    let map = r.text();
    assert_eq!(map.matches("<url>").count(), 4, "{map}");
    assert!(map.contains(
        "<loc>https://ferns.example/articles/7?a=1&amp;b=2</loc><lastmod>2026-12-29</lastmod>"
    ));

    let home = c.get("/?from=mail").send().await.text();
    for tag in [
        "<link href=\"https://ferns.example/\" rel=\"canonical\">",
        "<meta content=\"All about &quot;ferns&quot;\" name=\"description\">",
        "<meta content=\"Ferns &amp; moss\" property=\"og:site_name\">",
        "<meta content=\"https://ferns.example/shop.jpg\" property=\"og:image\">",
    ] {
        assert!(home.contains(tag), "{tag} in {home}");
    }
    let about = c.get("/about").send().await.text();
    assert!(about.contains("Who we are") && about.contains("https://img.example/us.jpg"));
    let lost = c.get("/lost").send().await.text();
    assert!(!lost.contains("canonical"), "{lost}");

    try_out(&c, "seo").await;
    let (status, said) = try_out(&c, "seo").await;
    assert_eq!(status, 200, "{said}");
    let (_, screen) = get(&c, "/admin/api/screens/seo").await;
    let screen = screen.to_string();
    for text in [
        "0 of 4 pages are fine",
        "2 pages or links are broken",
        "It is broken: it answers 404.",
        "Fix the link to /lost: it answers 404.",
        "Describe 1 picture (alt).",
        "Write a description.",
    ] {
        assert!(screen.contains(text), "{text} in {screen}");
    }

    settings["hidden"] = json!("true");
    assert_eq!(switch_on(&c, "seo", settings).await.0, 200);
    let home = c.get("/").send().await.text();
    assert!(
        home.contains("<meta content=\"noindex\" name=\"robots\">"),
        "{home}"
    );
    assert_eq!(c.get("/sitemap.xml").send().await.status(), 404);
}

// --- backups ---

/// A storage service in memory.
#[derive(Clone, Default)]
struct Storage {
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    refuses: Arc<Mutex<bool>>,
}

impl Storage {
    async fn answer(self, call: Call) -> Result<(u16, String), String> {
        if *self.refuses.lock().unwrap() {
            return Ok((403, "<Error><Code>AccessDenied</Code></Error>".into()));
        }
        let signed = |(name, value): &(&str, String)| {
            *name == "authorization" && value.starts_with("AWS4-HMAC-SHA256 Credential=me/")
        };
        assert!(call.headers.iter().any(signed));
        let path = call.url.strip_prefix("https://s3.example/box").unwrap();
        let mut files = self.files.lock().unwrap();
        let name = path.trim_start_matches('/').to_string();
        Ok((
            200,
            match call.method {
                Method::PUT => {
                    files.insert(name, call.body.to_vec());
                    String::new()
                }
                Method::DELETE => {
                    files.remove(&name);
                    String::new()
                }
                _ => {
                    let all = files.iter().map(|(name, file)| {
                        let size = file.len();
                        format!("<Contents><Key>{name}</Key><Size>{size}</Size></Contents>")
                    });
                    all.collect()
                }
            },
        ))
    }
}

#[tokio::test]
async fn backups() {
    let home = folder();
    let data = home.join("data");
    std::fs::create_dir_all(data.join("uploads")).unwrap();
    std::fs::write(data.join("uploads/fern.jpg"), "a picture").unwrap();
    let db = Db::open(format!("sqlite:{}", data.join("app.db").display()));
    db.run("CREATE TABLE notes (text TEXT)", params![])
        .await
        .unwrap();
    let add = "INSERT INTO notes VALUES ('Zoë')";
    db.run(add, params![]).await.unwrap();

    let copies = data.join("backups");
    let storage = Storage::default();
    // The folder has the database and the backups in it as well.
    let backup = Backup::new(&copies).database(db.clone()).files(&data).web({
        let storage = storage.clone();
        move |call| storage.clone().answer(call)
    });
    let c = app(Admin::new().plugin(backup), |app| app).await;
    let mut settings = json!({ "password": "too short", "when": "Every day", "keep": "2" });
    assert_eq!(switch_on(&c, "backup", settings.clone()).await.0, 422);
    settings["password"] = json!("a long password");
    let (status, said) = switch_on(&c, "backup", settings.clone()).await;
    assert_eq!(status, 200, "{said}");
    assert!(!said.to_string().contains("a long password"));

    let run = || async {
        let r = c
            .post("/admin/api/plugins/backup/run")
            .json(&json!({ "job": "make" }));
        let r = r.send().await;
        (r.status().as_u16(), r.text())
    };
    let (status, said) = run().await;
    assert!(status == 200 && said.contains("2 files"), "{said}");
    // It is not time for another.
    assert!(run().await.1.contains("Not yet"));

    let made = || {
        let all = std::fs::read_dir(&copies).unwrap();
        let mut all: Vec<_> = all.map(|entry| entry.unwrap().path()).collect();
        all.sort();
        all
    };
    let [file] = made().try_into().unwrap();
    let to = home.join("back");
    assert_eq!(open_backup(&file, &to, "a long password").unwrap(), 2);
    let old = Db::open(format!("sqlite:{}", to.join("databases/app.db").display()));
    let text: String = old
        .value("SELECT text FROM notes", params![])
        .await
        .unwrap();
    assert_eq!(text, "Zoë");
    let inside = to.join("files").join(data.strip_prefix("/").unwrap());
    assert_eq!(
        std::fs::read(inside.join("uploads/fern.jpg")).unwrap(),
        b"a picture"
    );
    assert!(!inside.join("backups").exists() && !inside.join("app.db").exists());

    // Older ones make place, here and at the storage service.
    std::fs::copy(&file, copies.join("backup-2025-01-01-000000.hive")).unwrap();
    std::fs::write(copies.join("mine.txt"), "stays").unwrap();
    for name in [
        "backup-2025-01-01-000000.hive",
        "backup-2025-01-02-000000.hive",
        "other",
    ] {
        storage.files.lock().unwrap().insert(name.into(), vec![1]);
    }
    for (key, value) in [
        ("address", "https://s3.example"),
        ("region", "eu"),
        ("bucket", "box"),
        ("id", "me"),
    ] {
        settings[format!("s3-{key}")] = json!(value);
    }
    settings["password"] = json!("");
    assert_eq!(
        switch_on(&c, "backup", settings.clone()).await.0,
        422,
        "no secret key"
    );
    settings["s3-secret"] = json!("s");
    let (status, said) = switch_on(&c, "backup", settings).await;
    assert_eq!(status, 200, "{said}");
    // The name has the second in it.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (status, said) = try_out(&c, "backup").await;
    assert!(
        status == 200 && said.to_string().contains("also sent"),
        "{said}"
    );
    assert_eq!(made().len(), 3, "two, and mine.txt");
    let there: Vec<String> = storage.files.lock().unwrap().keys().cloned().collect();
    assert_eq!(there.len(), 3, "{there:?}");
    assert!(there[0] == "backup-2025-01-02-000000.hive" && there[2] == "other");
    let sent = storage.files.lock().unwrap()[&there[1]].clone();
    assert_eq!(sent, std::fs::read(copies.join(&there[1])).unwrap());

    // What goes wrong is told, and tried again the next time.
    *storage.refuses.lock().unwrap() = true;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (_, said) = try_out(&c, "backup").await;
    assert!(said.to_string().contains("refuses this key"), "{said}");
    let (_, all) = get(&c, "/admin/api/plugins").await;
    assert!(all.to_string().contains("was not sent"), "{all}");
    *storage.refuses.lock().unwrap() = false;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    assert!(run().await.1.contains("also sent"));

    drop((db, old));
    std::fs::remove_dir_all(&home).unwrap();
}
