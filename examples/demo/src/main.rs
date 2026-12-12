use std::path::PathBuf;

use hive::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Serialize, Deserialize)]
struct User {
    id: i64,
    name: String,
    profile_url: String,
}

#[derive(Debug, Deserialize)]
struct LoginForm {
    username: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct EchoPayload {
    message: String,
}

#[get("/")]
async fn index(ctx: RenderContext) -> Result<Html<String>, HttpError> {
    ctx.render_template("index.html", context! { title => "Hive — Home" })
}

#[post("/login")]
async fn login(
    session: Session,
    url_for: UrlFor,
    Form(form): Form<LoginForm>,
) -> Result<Redirect, HttpError> {
    if form.username.trim().is_empty() {
        return Err(abort(400, "Username is required"));
    }
    session.set("user", &form.username)?;
    session.flash("success", format!("Welcome back, {}!", form.username));
    Ok(redirect(url_for.build("index", &[])?))
}

#[post("/logout")]
async fn logout(session: Session, url_for: UrlFor) -> Result<Redirect, HttpError> {
    session.clear();
    Ok(redirect(url_for.build("index", &[])?))
}

#[get("/users/<int:id>")]
async fn get_user(Path(id): Path<i64>, url_for: UrlFor) -> Result<Json<User>, HttpError> {
    if id <= 0 {
        return Err(abort(404, "User not found"));
    }
    let profile_url = url_for.build("api.get_user", &[("id", &id.to_string())])?;
    Ok(jsonify(User {
        id,
        name: format!("User #{id}"),
        profile_url,
    }))
}

#[post("/echo")]
async fn echo(Json(payload): Json<EchoPayload>) -> (Json<EchoPayload>, u16) {
    (Json(payload), 201)
}

#[get("/health")]
async fn health() -> Json<serde_json::Value> {
    jsonify(json!({ "status": "ok", "framework": "hive" }))
}

fn build_app(templates_dir: PathBuf, static_dir: PathBuf) -> Result<CompiledApp, HiveError> {
    let api_bp = Blueprint::new("api")
        .url_prefix("/api/v1")
        .route(get_user)
        .route(echo)
        .after_request(|_ctx, resp| async move {
            Ok(resp.with_header(
                HeaderName::from_static("x-api-version"),
                HeaderValue::from_static("1"),
            ))
        })
        .error_handler(404, |_ctx, err| async move {
            (
                jsonify(json!({
                    "api_error": err.message,
                    "status": 404
                })),
                404,
            )
        });

    let config = Config::from_env();
    let secret = config
        .secret_key()
        .unwrap_or("dev-insecure-secret-key-change-me")
        .to_string();

    App::new()
        .config(config)
        .with(SessionConfig::new(secret))
        .with(Templates::from_dir(templates_dir))
        .with(StaticFiles::new("/static", static_dir))
        .before_request(|ctx| async move {
            ctx.g.set_str("request_tag", "hive-req");
            Ok(None)
        })
        .route(index)
        .route(login)
        .route(logout)
        .route(health)
        .register_blueprint(api_bp)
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
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let app = build_app(resolve_asset_dir("templates"), resolve_asset_dir("static"))?;

    if std::env::var("HIVE_PRINT_ROUTES").is_ok() {
        print!("{}", app.format_routes_table());
        return Ok(());
    }

    let host = std::env::var("HIVE_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("HIVE_PORT").unwrap_or_else(|_| "5000".into());
    app.serve(format!("{host}:{port}")).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_client() -> TestClient {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let app = build_app(base.join("templates"), base.join("static")).unwrap();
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
            .form(&[("username", "nick")])
            .send()
            .await;
        login_resp.assert_status(302);
        assert_eq!(login_resp.header("location"), Some("/"));
        assert!(client.cookie("hive_session").is_some());

        // 3. Follow redirect: session persists & flash message renders once
        let signed_in = client.get("/").send().await;
        signed_in.assert_status(200);
        let body1 = signed_in.text();
        assert!(body1.contains("Signed in as <strong>nick</strong>"));
        assert!(body1.contains("Welcome back, nick!"));

        // 4. Next GET: still signed in, flash message consumed
        let second = client.get("/").send().await;
        second.assert_status(200);
        let body2 = second.text();
        assert!(body2.contains("Signed in as <strong>nick</strong>"));
        assert!(!body2.contains("Welcome back, nick!"));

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
