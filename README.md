# Hive

A modular, **Flask-inspired async Rust backend framework** built directly on `tokio` and `hyper` 1.x.

Hive brings the core concept behind Flask to idiomatic Rust: a small, approachable core with composable Blueprints, request lifecycle hooks, signed sessions, Jinja2-compatible templates, static file serving, an in-process test client, and a developer CLI—all opt-in via Cargo crates and feature flags.

---

## Philosophy

- **Minimal core, opt-in batteries**: Start with `hive-core` for routing, extractors, blueprints, hooks, and errors; opt into sessions, MiniJinja templates, static files, and testing only when needed.
- **Flask ergonomics, Rust safety**: Flask-style route patterns (`<int:id>`, `<uuid:id>`, `<path:rest>`), `#[get]` / `#[post]` / `#[route]` proc-macros, `Blueprint` composition, `before_request` / `after_request` / `teardown_request` hooks, `url_for`, `abort()`, and `app.test_client()`. Handlers read the request through per-request globals (`request()`, `session()`, `g()`) or typed extractors, whichever reads better.
- **Async-first on `tokio` + `hyper`**: Direct `hyper` 1.x HTTP/1.1 & HTTP/2 server with graceful shutdown and zero framework lock-in.
- **Production-ready containers**: Ships with a multi-stage [`cargo-chef`](https://github.com/LukeMathWalker/cargo-chef) [`Dockerfile`](Dockerfile) for fast, cached Docker builds out of the box.

---

## Quickstart

```rust
use hive::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct LoginForm {
    username: String,
}

#[get("/")]
async fn index() -> Reply {
    render_template!("index.html", title = "Home")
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

#[get("/users/<int:id>", blueprint = api)]
async fn get_user(id: i64) -> Reply {
    if id <= 0 {
        abort!(404, "User not found");
    }
    json!({ "id": id, "profile_url": url_for!("api.get_user", id = id) })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    App::new()
        .with(SessionConfig::new("change-me"))
        .with(Templates::from_dir("templates"))
        .register_blueprint(Blueprint::new("api").url_prefix("/api/v1"))
        .run("127.0.0.1:5000") // routes above register themselves
        .await?;
    Ok(())
}
```

---

## Writing handlers

- **URL values are arguments.** In `#[get("/posts/<int:year>/<slug>")]`, write
  `async fn post(year: i32, slug: String)`. A misspelled name is a compile error that lists
  the names the rule has.
- **`-> Reply`** lets a handler end with (or `return`) anything that makes a response: a string,
  `json!({...})`, `Json(value)`, `Html(...)`, `redirect(...)`, `(body, 201)`. `?` works on
  any error: like an uncaught exception in Flask it becomes a 500, and the details go to the log,
  not to the client. A handler that panics also answers 500.
- **`abort!(404)`**, **`abort!(400, "bad {thing}")`** stop the request.
- **Request globals**: `request()` (method, uri, `header("x")`, `arg("q")`, `args::<T>()`, path
  values, endpoint), `g()`, `session()`, `flash!`, `url_for!`, `render_template!`. They work in
  handlers and hooks. They are per request and survive `.await`, but not `tokio::spawn`: clone what
  you need first. `try_request()` returns `None` outside a request.
- **Request bodies** stay typed arguments: `form: Form<T>`, `body: Json<T>`, `query: Query<T>`;
  use the fields directly (`form.username`).
- **Self-registration**: every `#[get]`/`#[post]`/`#[route]`/… and hook attribute in the program is
  added by `App::build()`. `blueprint = api` puts it on the registered blueprint named `api`
  (`blueprint = admin.users` for a nested one). `App::new().manual_routes()` turns this off; then
  add routes with `.route(index)`.
- **Hooks**: `#[before_request]` (`async fn f()`, return `Some(response)` to answer early),
  `#[after_request]` (`async fn f(resp: Response) -> Response`, e.g. `resp.header("x", "1")`),
  `#[errorhandler(404)]` (`async fn f(err: HttpError) -> Reply`; the page keeps the 404 unless it
  sets another status). All take `blueprint = name`. They run after hooks added by components
  (so `session()` is ready); the order between several hook attributes is not fixed, so don't
  make one depend on another.
- Typed extractors (`Path<T>`, `Session`, `UrlFor`, `G`, `State<T>`, …) and closure-based
  `.add_route(...)` / `.before_request(|ctx| ...)` still work.

---

## Flask → Hive Mapping

| Flask | Hive |
| :--- | :--- |
| `Flask(__name__)` | `App::new()` |
| `@app.route("/users/<int:id>")` + `def user(id)` | `#[get("/users/<int:id>")]` + `async fn user(id: i64) -> Reply` |
| `@bp.route(...)` | `#[get("/...", blueprint = api)]` + `Blueprint::new("api").url_prefix("/api")` |
| `request`, `request.args.get("q")` | `request()`, `request().arg("q")` |
| `request.form` / `request.get_json()` | `form: Form<T>` / `body: Json<T>` arguments |
| `g` | `g()` |
| `session["user"] = name`, `flash(...)` | `session().set("user", name)?`, `flash!("success", "...")` |
| `abort(404)` | `abort!(404)` |
| `return {"ok": True}`, `return body, 201` | `json!({"ok": true})`, `(body, 201)` |
| `redirect(url_for("index"))` | `redirect(url_for!("index"))` |
| `render_template("x.html", title=t)` | `render_template!("x.html", title = t)` |
| `@app.before_request` / `after_request` / `errorhandler(404)` | `#[before_request]` / `#[after_request]` / `#[errorhandler(404)]` |
| `static_folder` / `send_from_directory` | `hive-static`: async streaming files, MIME detection, ETag/`304`, traversal defense |
| `app.test_client()` | `TestClient::new(app)` (`hive-testing`: in-process, persistent cookie jar, JSON/form helpers) |
| `flask routes` / `flask new` | `hive` CLI (`hive-cli`) |

---

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| [`crates/hive`](crates/hive) | Facade crate re-exporting all enabled components via `hive::prelude::*` |
| [`crates/hive-core`](crates/hive-core) | `App`, `Blueprint`, Flask-converter router, `url_for`, extractors, `IntoResponse`, hooks, `G`, `Config`, `HttpError`, Hyper 1.x server |
| [`crates/hive-macros`](crates/hive-macros) | Proc-macros: `#[route]`, `#[get]`, `#[post]`, `#[put]`, `#[delete]`, `#[patch]`, `#[head]`, `#[before_request]`, `#[after_request]`, `#[errorhandler]` |
| [`crates/hive-session`](crates/hive-session) | HMAC-SHA256 signed & timestamped cookie sessions, key rotation, `SessionStore` trait, flash messages |
| [`crates/hive-templates`](crates/hive-templates) | MiniJinja template engine with autoescaping and Flask-style context globals |
| [`crates/hive-static`](crates/hive-static) | Async static file serving and `send_from_directory` with ETag & path-traversal protection |
| [`crates/hive-testing`](crates/hive-testing) | In-process `TestClient` with persistent cookie jar and response assertions |
| [`crates/hive-cli`](crates/hive-cli) | Developer CLI (`hive new`, `hive routes`, `hive run`) |
| [`examples/demo`](examples/demo) | Full demo app combining Blueprints, hooks, sessions, flash messages, MiniJinja templates, and static assets |

---

## Docker & Cargo Chef

Hive ships with a ready-to-use multi-stage `Dockerfile` powered by **`cargo-chef`**, caching compiled dependencies separately from application source changes:

```bash
# Build the container image (dependencies cached via cargo-chef)
docker build -t hive-demo .

# Run the demo server on port 5000
docker run --rm -p 5000:5000 hive-demo
```

To verify or inspect the local dependency recipe directly with `cargo-chef`:

```bash
cargo chef prepare --recipe-path recipe.json
```

---

## Local Development

```bash
# Run the entire workspace test suite
cargo test --workspace

# Run the demo server (http://127.0.0.1:5000)
cargo run --bin hive-demo

# Use the Hive CLI
cargo run --bin hive -- --help
```

---

## License

Dual-licensed under MIT or Apache-2.0.
