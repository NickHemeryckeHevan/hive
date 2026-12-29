//! The things a real app needs: uploads, sessions on the server, slashes, OPTIONS, CSRF, …

use hive::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Photo {
    title: String,
    year: u16,
}

#[post("/photos")]
async fn upload(files: Files) -> Reply {
    let info: Photo = files.form()?;
    let photo = files.get("photo").or_abort(400, "Pick a photo")?;
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("uploads");
    let name = photo.save_in(&folder).await?;
    let same = std::fs::read(folder.join(&name))? == photo.bytes()[..];
    json!({ "name": name, "title": info.title, "year": info.year, "same": same })
}

#[post("/title")]
async fn title(form: Form<Photo>) -> Reply {
    format!("{} {}", form.title, form.year)
}

#[get("/")]
#[get("/home")]
#[get("/home/<name>")]
async fn home() -> Reply {
    request()
        .path_params
        .get("name")
        .cloned()
        .unwrap_or("home".into())
}

#[get("/about/")]
async fn about() -> Reply {
    "about"
}

#[get("/", blueprint = admin)]
async fn admin_home() -> Reply {
    url_for!("admin.admin_home")
}

#[get("/login")]
async fn login() -> Reply {
    session().regenerate();
    session().set("user", "robin")?;
    "in"
}

#[post("/logout")]
async fn logout() -> Reply {
    session().clear();
    "out"
}

#[get("/who")]
async fn who() -> Reply {
    session().get_str("user").unwrap_or("nobody".into())
}

#[get("/ip")]
async fn ip() -> Reply {
    request().remote_addr.map(|ip| ip.to_string()).or_404()?
}

struct Motto(&'static str);

#[get("/motto")]
async fn motto() -> Reply {
    state::<Motto>().0
}

#[get("/euro")]
async fn euro() -> Reply {
    render_template!("euro.html", price = 5)
}

fn app(sessions: SessionConfig) -> App {
    App::new()
        .state(Motto("buzz"))
        .with(sessions)
        .with(
            Templates::new()
                .add_template("euro.html", "{{ price|euro }} {{ request.endpoint }}")
                .configure(|env| env.add_filter("euro", |n: i64| format!("€ {n},00"))),
        )
        .register_blueprint(Blueprint::new("admin").url_prefix("/admin"))
}

fn client() -> TestClient {
    TestClient::from_app(app(SessionConfig::new("k")))
}

#[tokio::test]
async fn uploads() {
    let c = client();
    let fields = [("title", "Zee & zon"), ("year", "2026")];
    let send = || {
        c.post("/photos")
            .multipart(&fields, &[("photo", "../My pic.png", b"\x89PNG\r\n\0")])
            .send()
    };
    let _ = std::fs::remove_dir_all(concat!(env!("CARGO_TARGET_TMPDIR"), "/uploads"));
    let first: serde_json::Value = send().await.json();
    assert_eq!(
        first,
        json!({ "name": "My_pic.png", "title": "Zee & zon", "year": 2026, "same": true })
    );
    let second: serde_json::Value = send().await.json();
    assert_eq!(second["name"], "My_pic-1.png", "never overwrites");

    let none = c.post("/photos").multipart(&fields, &[("photo", "", b"")]);
    let r = none.send().await;
    r.assert_status(400);
    assert!(r.text().contains("Pick a photo"));
    c.post("/photos")
        .form(&fields)
        .send()
        .await
        .assert_status(415);

    // `Form<T>` reads both kinds of form.
    for req in [
        c.post("/title").multipart(&fields, &[]),
        c.post("/title").form(&fields),
    ] {
        assert_eq!(req.send().await.text(), "Zee & zon 2026");
    }
}

#[tokio::test]
async fn several_routes_and_slashes() {
    let c = client();
    assert_eq!(c.get("/").send().await.text(), "home");
    assert_eq!(c.get("/home").send().await.text(), "home");
    assert_eq!(c.get("/home/robin").send().await.text(), "robin");
    let url = |params: &[(&str, &str)]| c.app().url_for("home", params).unwrap();
    assert!(["/", "/home"].contains(&url(&[]).as_str()));

    let r = c.get("/about?x=1").send().await;
    r.assert_status(308);
    assert_eq!(r.header("location"), Some("/about/?x=1"));
    assert_eq!(c.get("/admin/").send().await.text(), "/admin/");
    c.get("/admin").send().await.assert_status(308);
    c.get("/who/").send().await.assert_status(404);
}

#[tokio::test]
async fn options_and_head() {
    let c = client();
    let r = c.request(Method::OPTIONS, "/logout").send().await;
    r.assert_status(200);
    assert_eq!(r.header("allow"), Some("OPTIONS, POST"));
    let r = c.get("/logout").send().await;
    r.assert_status(405);
    assert_eq!(r.header("allow"), Some("OPTIONS, POST"));
    let r = c.head("/who").send().await;
    assert_eq!((r.header("content-length"), r.text().len()), (Some("6"), 0));
}

#[tokio::test]
async fn logging_out_removes_the_cookie_on_its_own_path() {
    let mut cfg = SessionConfig::new("k");
    cfg.path = "/app".into();
    let c = TestClient::from_app(app(cfg));
    c.get("/login").send().await.assert_status(200);
    let r = c.post("/logout").send().await;
    let cookie = r.header("set-cookie").unwrap();
    assert!(
        cookie.contains("Path=/app") && cookie.contains("Max-Age=0"),
        "{cookie}"
    );
}

#[tokio::test]
async fn sessions_on_the_server() {
    let c = TestClient::from_app(app(SessionConfig::new("k").store(MemoryStore::new())));
    c.get("/login").send().await.assert_status(200);
    let first = c.cookie("hive_session").unwrap();
    let r = c.get("/who").send().await;
    assert_eq!(r.text(), "robin");
    assert_eq!(r.header("vary"), Some("Cookie"));

    c.get("/login").send().await.assert_status(200);
    let second = c.cookie("hive_session").unwrap();
    let who = async |cookie: &str| {
        let r = c
            .get("/who")
            .header("cookie", format!("hive_session={cookie}"));
        r.send().await.text()
    };
    assert_eq!(who(&first).await, "nobody", "a login makes a new id");
    assert_eq!(who(&second).await, "robin");

    c.post("/logout").send().await.assert_status(200);
    assert_eq!(who(&second).await, "nobody", "a copied cookie is worthless");
}

#[tokio::test]
async fn other_sites_cannot_post() {
    let c = client();
    let post = |origin: &str| {
        c.post("/logout")
            .header("host", "example.com")
            .header("origin", origin)
            .send()
    };
    post("https://example.com").await.assert_status(200);
    post("https://evil.com").await.assert_status(403);
    c.post("/logout").send().await.assert_status(200);

    let trusting = app(SessionConfig::new("k"));
    let trusting = trusting.config(Config::new().set("TRUSTED_ORIGINS", "https://evil.com"));
    TestClient::from_app(trusting)
        .post("/logout")
        .header("host", "example.com")
        .header("origin", "https://evil.com")
        .send()
        .await
        .assert_status(200);
}

#[tokio::test]
async fn state_and_template_filters() {
    let c = client();
    assert_eq!(c.get("/motto").send().await.text(), "buzz");
    assert_eq!(c.get("/euro").send().await.text(), "€ 5,00 euro");
}

#[test]
fn a_missing_secret_is_explained() {
    let app = App::new()
        .manual_routes()
        .config(Config::new().set("DEBUG", false))
        .with(SessionConfig::default());
    let err = app.build().err().expect("no secret").to_string();
    assert!(err.contains("HIVE_SECRET_KEY"), "{err}");
    let app = App::new()
        .manual_routes()
        .config(Config::new().set("SECRET_KEY", "s"))
        .with(SessionConfig::default());
    assert!(app.build().is_ok());
}

#[tokio::test]
async fn templates_reload_while_debugging() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("templates");
    std::fs::create_dir_all(&dir).unwrap();
    for (debug, after_edit) in [(true, "two"), (false, "one")] {
        std::fs::write(dir.join("t.html"), "one").unwrap();
        let c = TestClient::from_app(
            App::new()
                .manual_routes()
                .config(Config::new().set("DEBUG", debug))
                .with(Templates::from_dir(&dir))
                .get("/", async || render_template("t.html", ())),
        );
        assert_eq!(c.get("/").send().await.text(), "one");
        std::fs::write(dir.join("t.html"), "two").unwrap();
        assert_eq!(c.get("/").send().await.text(), after_edit);
    }
}
