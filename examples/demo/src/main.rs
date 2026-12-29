use std::path::PathBuf;

use hive::prelude::*;
use serde::{Deserialize, Serialize};

/// Someone who uses the demo.
#[derive(Debug, Serialize, Deserialize, Schema)]
struct User {
    id: i64,
    name: String,
    /// Address of this user in the API
    profile_url: String,
}

/// Managed in the admin panel at /admin/.
#[derive(Debug, Clone, Serialize, Deserialize, AdminModel)]
struct Article {
    id: i64,
    title: String,
    #[admin(choices("draft", "review", "published"))]
    status: String,
    #[admin(help = "Shown on the home page")]
    featured: bool,
    #[admin(date)]
    publish_on: Option<String>,
    #[admin(optional)]
    words: Option<u32>,
    #[admin(long, optional, help = "Markdown is fine")]
    body: String,
}

fn sample_articles() -> MemoryTable<Article> {
    let article =
        |id, title: &str, status: &str, featured, publish_on: Option<&str>, words| Article {
            id,
            title: title.into(),
            status: status.into(),
            featured,
            publish_on: publish_on.map(Into::into),
            words,
            body: String::new(),
        };
    MemoryTable::new([
        article(
            1,
            "How leaves breathe",
            "published",
            true,
            Some("2026-11-02"),
            Some(1240),
        ),
        article(
            2,
            "Building with light",
            "review",
            false,
            Some("2027-01-15"),
            Some(860),
        ),
        article(3, "Winter in the forest", "draft", false, None, None),
    ])
}

#[derive(Debug, Deserialize)]
struct LoginForm {
    username: String,
}

#[derive(Debug, Serialize, Deserialize, Schema)]
struct EchoPayload {
    #[check(not_blank, max_length = 500)]
    message: String,
}

#[get("/")]
async fn index() -> Reply {
    render_template!("index.html", title = "Hive — Home")
}

#[post("/login")]
async fn login(form: Form<LoginForm>) -> Reply {
    if form.username.trim().is_empty() {
        abort!(400, "Username is required");
    }
    session().set("user", &form.username)?;
    flash!("success", "Welcome back, {}!", form.username);
    redirect(url_for!("index"))
}

#[post("/logout")]
async fn logout() -> Reply {
    session().clear();
    redirect(url_for!("index"))
}

#[before_request]
async fn tag_request() {
    g().set_str("request_tag", "hive-req");
}

// --- JSON API, mounted at /api/v1 by the `api` blueprint in `build_app`. Try it at /docs/ ---

/// One user.
#[get("/users/<int:id>", blueprint = api)]
async fn get_user(id: i64) -> Reply<Json<User>> {
    if id <= 0 {
        abort!(404, "User not found");
    }
    Json(User {
        id,
        name: format!("User #{id}"),
        profile_url: url_for!("api.get_user", id = id),
    })
}

/// Send back what came in.
#[post("/echo", blueprint = api)]
async fn echo(Json(payload): Json<EchoPayload>) -> Reply<Created<EchoPayload>> {
    Created(payload)
}

/// The time, every second. `new EventSource("/api/v1/clock")` in the browser console.
#[get("/clock", blueprint = api)]
async fn clock() -> Events {
    Events::new(|mut out| async move {
        loop {
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            out.send(&since.map_or(0, |d| d.as_secs())).await?;
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    })
}

#[after_request(blueprint = api)]
async fn api_version(resp: Response) -> Response {
    resp.header("x-api-version", "1")
}

#[errorhandler(404, blueprint = api)]
async fn api_not_found(err: HttpError) -> Reply {
    (json!({ "api_error": err.message, "status": 404 }), 404)
}

/// `new WebSocket("ws://127.0.0.1:5000/echo")` in the browser console.
#[websocket("/echo")]
async fn echo_socket(mut ws: WebSocket) -> Reply {
    while let Some(msg) = ws.recv().await {
        ws.send(msg).await?;
    }
}

fn build_app(config: Config) -> Result<CompiledApp, HiveError> {
    // Routes and hooks above register themselves; only the blueprint's prefix is set here.
    App::new()
        .config(config)
        .with(RequestLog)
        .with(Health::new())
        .with(SecurityHeaders::new())
        .with(Compression)
        .with(
            RateLimit::per_minute(10)
                .path("/login")
                .method(Method::POST),
        )
        .with(ApiDocs::new().title("Hive demo").only("/api"))
        .with(SessionConfig::default())
        .with(Templates::from_dir(resolve_asset_dir("templates")))
        .with(StaticFiles::new("/static", resolve_asset_dir("static")))
        .with(
            Admin::new()
                .title("Hive demo")
                .model::<Article>(sample_articles()),
        )
        .register_blueprint(Blueprint::new("api").url_prefix("/api/v1"))
        .build()
}

fn resolve_asset_dir(name: &str) -> PathBuf {
    let local = PathBuf::from(name);
    if local.exists() {
        return local;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(name)
}

#[tokio::main]
async fn main() -> Result<(), HiveError> {
    build_app(Config::from_env())?.run("127.0.0.1:5000").await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_client() -> TestClient {
        let app = build_app(
            Config::new()
                .set("SECRET_KEY", "test")
                .set("ADMIN_PASSWORD", "test"),
        )
        .unwrap();
        TestClient::new(app)
    }

    #[tokio::test]
    async fn full_flask_like_workflow() {
        let client = test_client();

        // 1. Render Jinja home page (not signed in)
        let home = client.get("/").send().await;
        home.assert_status(200);
        let html = home.text();
        assert!(html.contains("Not signed in yet."));
        assert!(html.contains("hive-req"));
        assert!(html.contains("/api/v1/users/42"));

        // 2. Log in via form POST -> sets signed cookie + flash message + 302 redirect
        let login_resp = client
            .post("/login")
            .form(&[("username", "robin")])
            .send()
            .await;
        login_resp.assert_status(302);
        assert_eq!(login_resp.header("location"), Some("/"));
        assert!(client.cookie("hive_session").is_some());

        // 3. Follow redirect: session persists & flash message renders once
        let signed_in = client.get("/").send().await;
        signed_in.assert_status(200);
        let body1 = signed_in.text();
        assert!(body1.contains("Signed in as <strong>robin</strong>"));
        assert!(body1.contains("Welcome back, robin!"));

        // 4. Next GET: still signed in, flash message consumed
        let second = client.get("/").send().await;
        second.assert_status(200);
        let body2 = second.text();
        assert!(body2.contains("Signed in as <strong>robin</strong>"));
        assert!(!body2.contains("Welcome back, robin!"));

        // 5. Blueprint JSON API + custom header + scoped 404 error handler
        let user_resp = client.get("/api/v1/users/42").send().await;
        user_resp.assert_status(200);
        assert_eq!(user_resp.header("x-api-version"), Some("1"));
        let user: User = user_resp.json();
        assert_eq!(user.id, 42);
        assert_eq!(user.profile_url, "/api/v1/users/42");

        let missing = client.get("/api/v1/users/0").send().await;
        missing.assert_status(404);
        let err_json: serde_json::Value = missing.json();
        assert_eq!(err_json["api_error"], "User not found");

        // 6. JSON POST returning tuple (body, 201)
        let echo_resp = client
            .post("/api/v1/echo")
            .json(&EchoPayload {
                message: "hello hive".into(),
            })
            .send()
            .await;
        echo_resp.assert_status(201);
        let echoed: EchoPayload = echo_resp.json();
        assert_eq!(echoed.message, "hello hive");

        let blank = client.post("/api/v1/echo").json(&json!({ "message": " " }));
        let blank = blank.send().await;
        blank.assert_status(422);
        assert_eq!(
            blank.json::<serde_json::Value>()["fields"]["message"],
            "is required"
        );

        // 7. Static CSS file
        let css = client.get("/static/style.css").send().await;
        css.assert_status(200);
        assert!(css.text().contains("font-family"));

        // 8. Logout clears session cookie
        let logout_resp = client.post("/logout").send().await;
        logout_resp.assert_status(302);
        let after_logout = client.get("/").send().await;
        assert!(after_logout.text().contains("Not signed in yet."));
    }
}
