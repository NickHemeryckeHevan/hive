use hive::{TestClient, TestResponse};
use hive_core::{App, Config};
use hive_session::SessionConfig;
use serde_json::json;

use super::*;
use crate::outside::tests::server_with;
use crate::{Admin, JsonFile, PluginState, PluginStore};

const TENANT: &str = "1b2c3d4e-0000-4000-8000-1234567890ab";

fn settings(more: &[(&str, &str)]) -> Settings {
    let all = [
        ("site", "https://a.example/"),
        ("people", "ada@a.example\n@b.example\n"),
        ("full", "ada@a.example"),
        ("google-id", "g-id"),
        ("google-secret", "g-secret"),
        ("microsoft-tenant", TENANT),
        ("microsoft-id", "m-id"),
        ("microsoft-secret", "m-secret"),
    ];
    all.iter().chain(more).copied().collect()
}

#[test]
fn settings_are_checked() {
    let wrong = |more: &[(&str, &str)]| SignIn::new().check(&settings(more)).err();
    let at = |more: &[(&str, &str)]| wrong(more).and_then(|w| w.key).unwrap_or_default();
    assert_eq!(wrong(&[]), None);
    assert_eq!(wrong(&[("site", "http://localhost:5000")]), None);
    for site in [
        "http://a.example",
        "https://a.example/shop",
        "https://",
        "http://localhost.a.example",
        "https://me@a.example",
    ] {
        assert_eq!(at(&[("site", site)]), "site", "{site}");
    }
    assert_eq!(at(&[("people", "ada")]), "people");
    assert_eq!(
        at(&[("full", "*@a.example")]),
        "",
        "a strange name, but it is one"
    );
    assert_eq!(at(&[("google-secret", "")]), "google-secret");
    assert_eq!(at(&[("google-id", "")]), "google-id");
    for tenant in ["", "common", "organizations", "a.example"] {
        assert_eq!(at(&[("microsoft-tenant", tenant)]), "microsoft-tenant");
    }
    let none = [
        "google-id",
        "google-secret",
        "microsoft-id",
        "microsoft-secret",
    ];
    assert!(wrong(&none.map(|key| (key, ""))).is_some());
}

fn google() -> Value {
    json!({
        "iss": "https://accounts.google.com", "aud": "g-id", "exp": 1000, "nonce": "n",
        "sub": "77", "email": "Ada@A.example", "email_verified": true,
    })
}

fn microsoft_token() -> Value {
    json!({
        "iss": format!("https://login.microsoftonline.com/{TENANT}/v2.0"), "aud": "m-id",
        "exp": 1000, "nonce": "n", "tid": TENANT, "oid": "88",
        "preferred_username": "jon@b.example", "email": "ada@a.example",
    })
}

#[test]
fn tokens_are_checked() {
    let read = |way, claims: &Value, now| identity(way, &settings(&[]), claims, "n", now);
    let who = read(Way::Google, &google(), 1000).unwrap();
    assert_eq!((&*who.address, &*who.account.id), ("ada@a.example", "77"));
    assert_eq!(who.account.domain, None);
    let who = read(Way::Microsoft, &microsoft_token(), 1000).unwrap();
    assert_eq!(
        who.address, "jon@b.example",
        "not the field that people can fill in"
    );
    assert_eq!(who.account.domain.as_deref(), Some("b.example"));

    assert!(read(Way::Google, &google(), 1000 + CLOCKS).is_ok());
    assert!(read(Way::Google, &google(), 1001 + CLOCKS).is_err());
    for (key, value) in [
        ("iss", json!("https://evil.example")),
        ("aud", json!("other")),
        ("aud", json!(["g-id", "other"])),
        ("nonce", json!("other")),
        ("exp", json!(null)),
        ("sub", json!("")),
        ("email", json!("")),
        ("email_verified", json!(false)),
        ("email_verified", json!(null)),
    ] {
        let mut claims = google();
        claims[key] = value;
        assert!(read(Way::Google, &claims, 1000).is_err(), "{key}");
    }
    let other = "99999999-0000-4000-8000-1234567890ab";
    for (key, value) in [
        ("tid", other),
        ("iss", "https://sts.windows.net/"),
        ("oid", ""),
    ] {
        let mut claims = microsoft_token();
        claims[key] = value.into();
        assert!(read(Way::Microsoft, &claims, 1000).is_err(), "{key}");
    }
    assert!(read(Way::Microsoft, &google(), 1000).is_err());
}

#[test]
fn a_domain_only_counts_for_accounts_of_it() {
    let account = |domain: Option<&str>| SignedIn {
        id: "1".into(),
        domain: domain.map(str::to_string),
    };
    let list = "ada@a.example\n@B.example";
    let on = |address, domain| is_on(list, address, &account(domain));
    assert!(on("ada@a.example", None));
    assert!(on("jon@b.example", Some("b.example")));
    assert!(
        !on("jon@b.example", None),
        "a private account with that address"
    );
    assert!(!on("jon@b.example", Some("c.example")));
    assert!(!on("jon@evilb.example", Some("evilb.example")));
    assert!(!on("jon@a.example", Some("a.example")));
}

// --- all of it, with a server in place of Google's ---

fn answer(status: &str, body: &Value) -> String {
    let body = body.to_string();
    let length = body.len();
    format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\n\r\n{body}")
}

fn token(claims: &Value) -> String {
    let middle = BASE64.encode(claims.to_string());
    answer(
        "200 OK",
        &json!({ "id_token": format!("e30.{middle}.c2ln") }),
    )
}

struct Site {
    client: TestClient,
    /// What the other side answers next.
    next: Arc<Mutex<String>>,
    asked: Arc<Mutex<Vec<String>>>,
    file: std::path::PathBuf,
}

async fn site(front: crate::Front, tries: usize) -> Site {
    let next = Arc::new(Mutex::new(String::new()));
    let say = || {
        let next = Arc::clone(&next);
        move || next.lock().unwrap().clone()
    };
    let (address, outside, asked) = server_with((0..tries).map(|_| say()).collect()).await;
    let door = Door {
        outside,
        instead: Some(format!("{address}/token")),
        ..Door::default()
    };
    let file = std::env::temp_dir().join(format!("hive-sign-in-{}.json", uuid::Uuid::new_v4()));
    let store = JsonFile::new(&file);
    let mut data = PluginData::default();
    let state = PluginState {
        on: true,
        settings: settings(&[])
            .all()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        ..PluginState::default()
    };
    data.plugins.insert("sign-in".into(), state);
    PluginStore::save(&store, &data).await.unwrap();
    let config = Config::new()
        .set("DEBUG", false)
        .set("SECRET_KEY", "k")
        .set("ADMIN_PASSWORD", "hunter2");
    let app = App::new()
        .manual_routes()
        .config(config)
        .with(SessionConfig::default())
        .with(
            Admin::new()
                .front(front)
                .plugin_store(store)
                .plugin(SignIn {
                    door: Arc::new(door),
                }),
        );
    Site {
        client: TestClient::from_app(app),
        next,
        asked,
        file,
    }
}

fn param(url: &str, name: &str) -> String {
    let (_, args) = url.split_once('?').unwrap();
    let args: Vec<(String, String)> = serde_urlencoded::from_str(args).unwrap();
    let found = args.into_iter().find(|(key, _)| key == name);
    found.unwrap_or_else(|| panic!("no {name} in {url}")).1
}

impl Site {
    async fn get(&self, path: &str) -> TestResponse {
        self.client.get(path).send().await
    }

    /// Press the button, and come back as this person.
    async fn log_in(&self, way: &str, mut claims: Value) -> TestResponse {
        let start = format!("/admin/login/{way}?next=/admin/_account");
        let to = self.get(&start).await;
        let to = to
            .assert_status(303)
            .header("location")
            .unwrap()
            .to_string();
        claims["nonce"] = param(&to, "nonce").into();
        claims["exp"] = (time::now() + 60).into();
        *self.next.lock().unwrap() = token(&claims);
        let state = param(&to, "state");
        self.get(&format!("/admin/login/{way}/back?code=c0de&state={state}"))
            .await
    }

    async fn refused(&self, answer: TestResponse) -> String {
        assert_eq!(answer.header("location"), Some("/admin/login"));
        let page = self.get("/admin/login").await.text();
        let (_, problem) = page.split_once("role=\"alert\">").expect("a problem");
        problem.split_once('<').unwrap().0.to_string()
    }
}

#[tokio::test]
async fn someone_logs_in_and_is_taken_off_the_list() {
    let site = site(crate::Front::Static, 6).await;
    let page = site.get("/admin/login?next=/admin/_account").await.text();
    assert!(page.contains("Sign in with Google") && page.contains("Sign in with Microsoft"));
    assert!(page.contains("google?next=%2Fadmin%2F_account"), "{page}");

    // What goes to Google.
    let to = site.get("/admin/login/google").await;
    let to = to.header("location").unwrap().to_string();
    assert!(to.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    assert_eq!(
        param(&to, "redirect_uri"),
        "https://a.example/admin/login/google/back"
    );
    assert!(!to.contains("g-secret"));

    let back = site.log_in("google", google()).await;
    assert_eq!(back.header("location"), Some("/admin/_account"));
    let page = site.get("/admin/_account").await.text();
    assert!(page.contains("<b>ada@a.example</b>") && !page.contains("HIVE_ADMIN_USER"));
    // The proof that belongs to the start of this attempt.
    let asked = site.asked.lock().unwrap()[0].clone();
    let (_, body) = asked.split_once("\r\n\r\n").unwrap();
    let body = format!("?{body}");
    assert_eq!(param(&body, "client_secret"), "g-secret");
    assert_eq!(param(&body, "code"), "c0de");
    assert_eq!(param(&body, "code_verifier").len(), 64);

    // She has full rights. Then she takes herself off the list, and is out at once.
    let saved = site.client.post("/admin/_plugins/sign-in").form(&[
        ("site", "https://a.example"),
        ("people", "@b.example"),
        ("google-id", "g-id"),
        ("microsoft-tenant", TENANT),
        ("microsoft-id", "m-id"),
    ]);
    saved.send().await.assert_status(303);
    let out = site.get("/admin/_account").await;
    assert!(
        out.header("location")
            .unwrap()
            .starts_with("/admin/login?next=")
    );
    let text = std::fs::read_to_string(&site.file).unwrap();
    let data: PluginData = serde_json::from_str(&text).unwrap();
    assert!(data.signed_in.is_empty(), "nothing is kept about her");
    let back = site.log_in("google", google()).await;
    let problem = site.refused(back).await;
    assert!(
        problem.starts_with("ada@a.example may not come in here."),
        "{problem}"
    );

    // Someone else of the company, without full rights.
    let back = site.log_in("microsoft", microsoft_token()).await;
    assert_eq!(back.header("location"), Some("/admin/_account"));
    site.get("/admin/_plugins/").await.assert_status(403);
    let _ = std::fs::remove_file(&site.file);
}

#[tokio::test]
async fn what_is_not_right_stays_out() {
    let site = site(crate::Front::Static, 8).await;
    // Another account with the same address.
    let back = site.log_in("google", google()).await;
    assert_eq!(back.header("location"), Some("/admin/_account"));
    site.client.post("/admin/logout").send().await;
    let mut other = google();
    other["sub"] = "78".into();
    let back = site.log_in("google", other).await;
    let problem = site.refused(back).await;
    assert!(
        problem.contains("was another Google account before"),
        "{problem}"
    );

    // A private account with an address of the company.
    let mut claims = google();
    claims["email"] = "jon@b.example".into();
    let back = site.log_in("google", claims).await;
    assert!(site.refused(back).await.contains("may not come in"));

    // Coming back without having left, with another state, for the other one, or twice.
    let asked = site.asked.lock().unwrap().len();
    let back = site.get("/admin/login/google/back?code=x&state=y").await;
    assert!(site.refused(back).await.contains("took too long"));
    let to = site.get("/admin/login/google").await;
    let state = param(to.header("location").unwrap(), "state");
    let path = format!("/admin/login/microsoft/back?code=x&state={state}");
    let back = site.get(&path).await;
    assert!(site.refused(back).await.contains("took too long"));
    let back = site.get(&path.replace("microsoft", "google")).await;
    assert!(site.refused(back).await.contains("took too long"));
    assert_eq!(
        site.asked.lock().unwrap().len(),
        asked,
        "Google was not asked"
    );

    // Someone who thinks better of it.
    let to = site.get("/admin/login/google").await;
    let state = param(to.header("location").unwrap(), "state");
    let path = format!("/admin/login/google/back?error=access_denied&state={state}");
    let back = site.get(&path).await;
    assert_eq!(
        site.refused(back).await,
        "You stopped logging in with Google."
    );

    // A wrong secret: the store says so.
    let to = site.get("/admin/login/google").await;
    let state = param(to.header("location").unwrap(), "state");
    *site.next.lock().unwrap() = answer("401 No", &json!({ "error": "invalid_client" }));
    let path = format!("/admin/login/google/back?code=x&state={state}");
    let back = site.get(&path).await;
    assert!(site.refused(back).await.contains("work now"));
    let password = [("name", "admin"), ("password", "hunter2")];
    let logged_in = site.client.post("/admin/login").form(&password).send();
    logged_in.await.assert_status(303);
    let store = site.get("/admin/_plugins/").await.text();
    assert!(
        store.contains("accept the settings: invalid_client."),
        "{store}"
    );

    site.get("/admin/login/facebook").await.assert_status(404);
    let _ = std::fs::remove_file(&site.file);
}

#[tokio::test]
async fn a_front_of_the_app_gets_the_buttons_too() {
    let site = site(crate::Front::app("nothing.html"), 1).await;
    let me: Value = site.get("/admin/api/me").await.json();
    assert_eq!(me["ways"][0]["url"], "/admin/login/google");
    assert_eq!(me["problem"], Value::Null);
    let mut claims = google();
    claims["email"] = "eve@c.example".into();
    site.log_in("google", claims).await;
    let me: Value = site.get("/admin/api/me").await.json();
    assert!(
        me["problem"]
            .as_str()
            .unwrap()
            .starts_with("eve@c.example may not")
    );
    let me: Value = site.get("/admin/api/me").await.json();
    assert_eq!(me["problem"], Value::Null, "only once");
    let _ = std::fs::remove_file(&site.file);
}
