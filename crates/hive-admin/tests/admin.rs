//! The admin panel as someone in a browser uses it.

use std::sync::Arc;

use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, AdminModel)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: i64,
    title: String,
    #[admin(choices("open", "done"))]
    status: String,
    urgent: bool,
    hours_spent: Option<u8>,
    #[admin(hidden)]
    internal_code: Option<String>,
    #[admin(long, optional)]
    notes: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(plural = "People", name = "Person")]
struct User {
    #[admin(id, manual)]
    email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
#[admin(readonly)]
struct LogEntry {
    id: String,
    text: String,
}

type Tasks = Arc<MemoryTable<Task>>;

fn task(id: i64, title: &str) -> Task {
    Task {
        id,
        title: title.into(),
        status: "open".into(),
        urgent: false,
        hours_spent: None,
        internal_code: Some(format!("secret-{id}")),
        notes: String::new(),
        tags: vec!["x".into()],
    }
}

fn config() -> Config {
    Config::new()
        .set("DEBUG", false)
        .set("SECRET_KEY", "k")
        .set("ADMIN_PASSWORD", "hunter2")
}

fn panel(tasks: &Tasks) -> Admin {
    let log = LogEntry {
        id: "a/b?c".into(),
        text: "<script>alert(1)</script>".into(),
    };
    Admin::new()
        .per_page(3)
        .model::<Task>(tasks.clone())
        .model::<User>(MemoryTable::default())
        .model::<LogEntry>(MemoryTable::new([log]))
}

fn app(config: Config, admin: Admin) -> App {
    App::new()
        .manual_routes()
        .config(config)
        .with(SessionConfig::default())
        .with(admin)
}

/// Someone logged in, and the tasks behind the panel.
async fn logged_in() -> (TestClient, Tasks) {
    let tasks: Tasks = Arc::new(MemoryTable::new([
        task(1, "Buy milk"),
        task(2, "call mum"),
        task(10, "Ship Hive"),
        task(4, "Zebra"),
    ]));
    let c = TestClient::from_app(app(config(), panel(&tasks)));
    let r = log_in(&c, "admin", "hunter2").await;
    r.assert_status(303);
    assert_eq!(r.header("location"), Some("/admin/"));
    (c, tasks)
}

async fn log_in(c: &TestClient, name: &str, password: &str) -> TestResponse {
    c.post("/admin/login")
        .form(&[("name", name), ("password", password)])
        .send()
        .await
}

const FORM: &[(&str, &str)] = &[
    ("title", "Plant tree"),
    ("status", "done"),
    ("urgent", "true"),
    ("hours_spent", "3"),
    ("notes", "line 1\r\nline 2"),
    ("tags", r#"["garden"]"#),
];

#[tokio::test]
async fn every_page_needs_a_login() {
    let tasks: Tasks = Arc::new(MemoryTable::new([task(1, "Buy milk")]));
    let c = TestClient::from_app(app(config(), panel(&tasks)));
    for path in [
        "/admin/",
        "/admin/tasks/",
        "/admin/tasks/?q=x",
        "/admin/tasks/add",
        "/admin/tasks/edit?id=1",
        "/admin/tasks/delete?id=1",
        "/admin/nothing/",
    ] {
        let r = c.get(path).send().await;
        r.assert_status(303);
        let to = r.header("location").unwrap();
        assert!(to.starts_with("/admin/login?next=%2Fadmin%2F"), "{to}");
        assert!(!r.text().contains("milk"));
    }
    for path in ["add", "edit?id=1", "delete"] {
        c.post(format!("/admin/tasks/{path}"))
            .form(&[("id", "1"), ("title", "x")])
            .send()
            .await
            .assert_status(303);
    }
    assert_eq!(*tasks.items(), [task(1, "Buy milk")]);

    // After logging in you go where you were going, but never to another site.
    for (next, to) in [
        ("/admin/tasks/?q=x", "/admin/tasks/?q=x"),
        ("https://evil.com", "/admin/"),
        ("//evil.com", "/admin/"),
        ("/admin.evil.com", "/admin/"),
    ] {
        let c = TestClient::new(c.app().clone());
        let url = format!("/admin/login?{}", encode(&[("next", next)]));
        let r = c
            .post(url)
            .form(&[("name", "admin"), ("password", "hunter2")])
            .send()
            .await;
        assert_eq!(r.header("location"), Some(to), "{next}");
    }
}

fn encode(pairs: &[(&str, &str)]) -> String {
    let escape = |s: &str| -> String { s.bytes().map(|b| format!("%{b:02X}")).collect() };
    let all: Vec<_> = pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", escape(v)))
        .collect();
    all.join("&")
}

#[tokio::test]
async fn passwords() {
    let tasks = Tasks::default();
    let c = TestClient::from_app(app(config(), panel(&tasks)));
    log_in(&c, "admin", "wrong").await.assert_status(401);
    log_in(&c, "root", "hunter2").await.assert_status(401);
    log_in(&c, "adminh", "unter2").await.assert_status(401);
    log_in(&c, "admin", "hunter2").await.assert_status(303);

    // The login is tied to the password: a new one logs everyone out.
    let cookie = format!("hive_session={}", c.cookie("hive_session").unwrap());
    let home = async |config: Config| {
        let c = TestClient::from_app(app(config, panel(&Tasks::default())));
        let r = c.get("/admin/").header("cookie", &cookie).send().await;
        r.status().as_u16()
    };
    assert_eq!(home(config()).await, 200);
    assert_eq!(home(config().set("ADMIN_PASSWORD", "other")).await, 303);

    c.post("/admin/logout").send().await.assert_status(303);
    c.get("/admin/").send().await.assert_status(303);

    // Guessing stops working, also with the right password.
    for _ in 0..10 {
        log_in(&c, "admin", "guess").await.assert_status(401);
    }
    log_in(&c, "admin", "hunter2").await.assert_status(429);
}

#[tokio::test]
async fn lists() {
    let (c, _) = logged_in().await;
    let titles = async |query: &str| -> Vec<String> {
        let html = c.get(format!("/admin/tasks/{query}")).send().await.text();
        let all = ["Buy milk", "call mum", "Ship Hive", "Zebra"];
        let mut found: Vec<_> = all
            .iter()
            .filter_map(|t| Some((html.find(&format!(">{t}</a></td>"))?, t.to_string())))
            .collect();
        found.sort();
        found.into_iter().map(|(_, t)| t).collect()
    };
    assert_eq!(titles("").await, ["Buy milk", "call mum", "Ship Hive"]);
    assert_eq!(titles("?page=2").await, ["Zebra"]);
    assert_eq!(
        titles("?sort=-id").await,
        ["Ship Hive", "Zebra", "call mum"]
    );
    assert_eq!(
        titles("?sort=title").await,
        ["Buy milk", "call mum", "Ship Hive"]
    );
    assert_eq!(titles("?q=MUM").await, ["call mum"]);
    assert_eq!(
        titles("?q=secret").await,
        [""; 0],
        "hidden fields stay hidden"
    );
    assert_eq!(titles("?is-status=done").await, [""; 0]);
    assert_eq!(titles("?is-urgent=false&q=z").await, ["Zebra"]);
    assert_eq!(
        titles("?sort=internal_code&page=99999999999").await,
        [""; 0]
    );

    let html = c.get("/admin/tasks/?q=e&sort=title").send().await.text();
    assert!(
        html.contains("sort=-title"),
        "a second click turns it around"
    );
    assert!(!html.contains("secret-"));
    let home = c.get("/admin/").send().await.text();
    assert!(home.contains("Tasks") && home.contains("People") && home.contains("Log entries"));
}

#[tokio::test]
async fn add_change_and_delete() {
    let (c, tasks) = logged_in().await;
    c.get("/admin/tasks/add").send().await.assert_status(200);
    let r = c.post("/admin/tasks/add").form(FORM).send().await;
    r.assert_status(303);
    let list = c.get("/admin/tasks/").send().await.text();
    assert!(list.contains("Task “Plant tree” was added."), "{list}");
    let again = c.get("/admin/tasks/").send().await.text();
    assert!(!again.contains("was added"));
    let expected = Task {
        id: 11,
        title: "Plant tree".into(),
        status: "done".into(),
        urgent: true,
        hours_spent: Some(3),
        internal_code: None,
        notes: "line 1\nline 2".into(),
        tags: vec!["garden".into()],
    };
    assert_eq!(tasks.items().last(), Some(&expected));

    // Changing keeps what the form doesn't show, and ignores attempts to send it.
    let html = c.get("/admin/tasks/edit?id=1").send().await.text();
    assert!(html.contains(r#"value="Buy milk""#), "{html}");
    let mut form = FORM.to_vec();
    form.retain(|(k, _)| *k != "urgent");
    form.extend([("id", "999"), ("internal_code", "hacked")]);
    c.post("/admin/tasks/edit?id=1")
        .form(&form)
        .send()
        .await
        .assert_status(303);
    let changed = Task {
        id: 1,
        urgent: false,
        internal_code: Some("secret-1".into()),
        ..expected
    };
    assert_eq!(tasks.items()[0], changed);

    // Deleting asks first.
    let r = c.get("/admin/tasks/delete?id=1&id=2").send().await;
    assert!(r.text().contains("these 2 tasks"), "{}", r.text());
    assert_eq!(tasks.items().len(), 5);
    c.post("/admin/tasks/delete")
        .form(&[("id", "1"), ("id", "2")])
        .send()
        .await
        .assert_status(303);
    let ids: Vec<i64> = tasks.items().iter().map(|t| t.id).collect();
    assert_eq!(ids, [10, 4, 11]);
    c.get("/admin/tasks/edit?id=1")
        .send()
        .await
        .assert_status(404);
    c.get("/admin/tasks/delete").send().await.assert_status(303);
}

#[tokio::test]
async fn mistakes_are_shown_and_nothing_is_lost() {
    let (c, tasks) = logged_in().await;
    let before = tasks.items().clone();
    let mut form = FORM.to_vec();
    form[0].1 = " ";
    form[3].1 = "three";
    let r = c.post("/admin/tasks/edit?id=1").form(&form).send().await;
    r.assert_status(422);
    let html = r.text();
    assert!(html.contains("Fill this in.") && html.contains("Enter a whole number."));
    assert!(html.contains(r#"value="three""#) && html.contains("line 2"));

    // Too large for the type of the field.
    form[0].1 = "ok";
    form[3].1 = "300";
    let r = c.post("/admin/tasks/edit?id=1").form(&form).send().await;
    r.assert_status(422);
    assert!(
        r.text().contains("Not saved: invalid value"),
        "{}",
        r.text()
    );
    assert_eq!(*tasks.items(), before);

    // An id people type in can be taken.
    let add = || {
        c.post("/admin/people/add")
            .form(&[("email", "a@b.c")])
            .send()
    };
    add().await.assert_status(303);
    let r = add().await;
    r.assert_status(422);
    assert!(r.text().contains("That email is taken."), "{}", r.text());
}

#[tokio::test]
async fn read_only_odd_ids_and_escaping() {
    let (c, _) = logged_in().await;
    let html = c.get("/admin/log-entries/").send().await.text();
    assert!(html.contains("&lt;script&gt;") && !html.contains("<script>"));
    assert!(!html.contains("Delete selected") && !html.contains("log-entries/add"));
    let r = c.get("/admin/log-entries/edit?id=a%2Fb%3Fc").send().await;
    r.assert_status(200);
    assert!(!r.text().contains(">Save<"));
    for (path, form) in [
        ("add", "text"),
        ("edit?id=a%2Fb%3Fc", "text"),
        ("delete", "id"),
    ] {
        c.post(format!("/admin/log-entries/{path}"))
            .form(&[(form, "a/b?c")])
            .send()
            .await
            .assert_status(403);
    }
    assert!(
        r.header("content-security-policy")
            .unwrap()
            .contains("default-src 'none'")
    );
    assert_eq!(r.header("cache-control"), Some("no-store"));
}

#[tokio::test]
async fn other_sites_stay_out_even_without_the_session_protection() {
    let tasks: Tasks = Arc::new(MemoryTable::new([task(1, "Buy milk")]));
    let app = App::new()
        .manual_routes()
        .config(config())
        .with(SessionConfig::default().csrf(false))
        .with(panel(&tasks));
    let c = TestClient::from_app(app);
    log_in(&c, "admin", "hunter2").await.assert_status(303);
    for path in ["/admin/tasks/delete", "/admin/login", "/admin/logout"] {
        c.post(path)
            .header("sec-fetch-site", "cross-site")
            .form(&[("id", "1")])
            .send()
            .await
            .assert_status(403);
    }
    assert_eq!(tasks.items().len(), 1);
}

#[tokio::test]
async fn your_own_accounts() {
    let admin = Admin::new()
        .login_with(|name, password| async move { Ok(name == "lena" && password == "pw") });
    let c = TestClient::from_app(app(config(), admin));
    log_in(&c, "admin", "hunter2").await.assert_status(401);
    log_in(&c, "lena", "pw").await.assert_status(303);
    assert!(c.get("/admin/").send().await.text().contains("lena"));

    let admin = Admin::new()
        .at("beheer")
        .guard("/login", || async { session().get_str("staff") });
    let app = app(config(), admin).get("/staff", async || {
        session().set("staff", "robin")?;
        Ok::<_, HttpError>("ok")
    });
    let c = TestClient::from_app(app);
    let r = c.get("/beheer/").send().await;
    assert_eq!(r.header("location"), Some("/login?next=%2Fbeheer%2F"));
    c.get("/staff").send().await.assert_status(200);
    assert!(c.get("/beheer/").send().await.text().contains("robin"));
}

#[tokio::test]
async fn a_password_is_made_up_while_debugging() {
    let config = Config::new().set("DEBUG", true).set("SECRET_KEY", "k");
    let app = app(config, Admin::new()).build().unwrap();
    let note = app.notes().first().expect("the password is shown").clone();
    let password = note.split(" / ").nth(1).unwrap().split(' ').next().unwrap();
    let c = TestClient::new(app);
    log_in(&c, "admin", "").await.assert_status(401);
    log_in(&c, "admin", password).await.assert_status(303);
}

#[test]
fn mistakes_in_the_setup_are_explained() {
    let error = |app: App| app.build().err().expect("must not start").to_string();
    let no_password = Config::new().set("DEBUG", false).set("SECRET_KEY", "k");
    assert!(error(app(no_password, Admin::new())).contains("HIVE_ADMIN_PASSWORD"));
    let no_sessions = App::new().manual_routes().with(Admin::new());
    assert!(error(no_sessions).contains("needs sessions"));
    let tasks = Tasks::default();
    let twice = panel(&tasks).model::<Task>(tasks.clone());
    assert!(error(app(config(), twice)).contains("both called `Tasks`"));
    // Two blueprints of one name would mix up their hooks.
    let clash = app(config(), Admin::new()).register_blueprint(Blueprint::new("hive_admin"));
    assert!(error(clash).contains("both named `hive_admin`"));
}

#[tokio::test]
async fn undo_on_the_static_pages() {
    use hive::hive_admin::plugins::Undo;
    let folder = std::env::temp_dir().join(format!("hive-undo-{}", std::process::id()));
    let tasks: Tasks = Arc::new(MemoryTable::new([task(1, "Buy milk")]));
    let plugins = folder.join("plugins.json").display().to_string();
    let undo = Undo::at(folder.join("history.json"));
    let config = config().set("ADMIN_PLUGINS_FILE", plugins);
    let c = TestClient::from_app(app(config, panel(&tasks).plugin(undo)));
    log_in(&c, "admin", "hunter2").await.assert_status(303);
    let page = c.get("/admin/tasks/delete?id=1").send().await.text();
    assert!(page.contains("t be undone."));
    let on = c.post("/admin/_plugins/undo").form(&[("days", "7")]);
    on.send().await.assert_status(303);
    let on = c.post("/admin/_plugins/undo").form(&[("_on", "true")]);
    on.send().await.assert_status(303);

    let page = c.get("/admin/tasks/delete?id=1").send().await.text();
    assert!(page.contains("You can undo this for 7 days."), "{page}");
    let r = c.post("/admin/tasks/delete").form(&[("id", "1")]);
    r.send().await.assert_status(303);
    let list = c.get("/admin/tasks/").send().await.text();
    let list = list.replace("&#x2f;", "/");
    let (_, action) = list.split_once("action=\"/admin/_undo/").expect("a button");
    let id = action.split_once('"').unwrap().0;
    let r = c.post(format!("/admin/_undo/{id}")).send().await;
    assert_eq!(r.header("location"), Some("/admin/tasks/"));
    let list = c.get("/admin/tasks/").send().await.text();
    assert!(list.contains("Task “Buy milk” is back."), "{list}");
    assert_eq!(*tasks.items(), [task(1, "Buy milk")]);
    let _ = std::fs::remove_dir_all(&folder);
}
