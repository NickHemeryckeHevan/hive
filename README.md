# Hive

A modular, **Flask-inspired async Rust backend framework** built directly on `tokio` and `hyper` 1.x.

Hive brings the core concept behind Flask to idiomatic Rust: a small, approachable core with composable Blueprints, request lifecycle hooks, signed sessions, Jinja2-compatible templates, static file serving, an in-process test client, and a developer CLI—all opt-in via Cargo crates and feature flags.

---

## Philosophy

- **Minimal core, opt-in batteries**: Start with `hive-core` for routing, extractors, blueprints, hooks, and errors; opt into sessions, MiniJinja templates, static files, and testing only when needed.
- **Flask ergonomics, Rust safety**: Flask-style route patterns (`<int:id>`, `<uuid:id>`, `<path:rest>`), `#[get]` / `#[post]` / `#[route]` proc-macros, `Blueprint` composition, `before_request` / `after_request` / `teardown_request` hooks, `url_for`, `abort()`, and `app.test_client()`—backed by compile-time typed extractors instead of mutable thread-locals.
- **Async-first on `tokio` + `hyper`**: Direct `hyper` 1.x HTTP/1.1 & HTTP/2 server with graceful shutdown and zero framework lock-in.
- **Production-ready containers**: Ships with a multi-stage [`cargo-chef`](https://github.com/LukeMathWalker/cargo-chef) [`Dockerfile`](Dockerfile) for fast, cached Docker builds out of the box.

---

## Quickstart

```rust
use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct User {
    id: i64,
    name: String,
}

#[get("/")]
async fn index() -> &'static str {
    "Hello from Hive!"
}

#[get("/users/<int:id>")]
async fn get_user(Path(id): Path<i64>, g: G) -> Result<Json<User>, HttpError> {
    if id <= 0 {
        return Err(abort(404, "User not found"));
    }
    g.set_str("viewed_user", id.to_string());
    Ok(Json(User {
        id,
        name: format!("User #{id}"),
    }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let api = Blueprint::new("api")
        .url_prefix("/api/v1")
        .route(get_user);

    let app = App::new()
        .route(index)
        .register_blueprint(api);

    app.run("127.0.0.1:5000").await
}
```

---

## Flask → Hive Mapping

| Flask Concept | Hive Equivalent |
| :--- | :--- |
| `Flask(__name__)` | `App::new()` |
| `@app.route("/users/<int:id>")` | `#[route("/users/<int:id>", methods = ["GET"])]` / `#[get("/users/<int:id>")]` |
| `Blueprint("api", url_prefix="/api")` | `Blueprint::new("api").url_prefix("/api")` |
| `request` proxy | Typed extractors: `Path<T>`, `Query<T>`, `Json<T>`, `Form<T>`, `Headers`, `Cookies`, `State<T>`, `Config` |
| `g` (request context) | `G` extractor (`g.insert::<T>(v)` / `g.get::<T>()` + string map for templates) |
| `abort(404)` & `@app.errorhandler(404)` | `Err(abort(404, "msg"))` & `.error_handler(404, handler)` |
| `before_request` / `after_request` / `teardown_request` | `.before_request(...)`, `.after_request(...)`, `.teardown_request(...)` (app & blueprint scoped) |
| `session` & `flash()` | `Session` extractor (`hive-session`: HMAC-SHA256 signed cookies, key rotation, flash messages) |
| `render_template()` (Jinja2) | `Templates` (`hive-templates`: powered by `minijinja` with `url_for`, `session`, `g`, `config`, `get_flashed_messages`) |
| `url_for("api.get_user", ...)` | `UrlFor` extractor / `app.url_for("api.get_user", &[("id", "42")])` |
| `static_folder` / `send_from_directory` | `hive-static`: async streaming files, MIME detection, ETag/`304`, traversal defense |
| `app.test_client()` | `TestClient::new(app)` (`hive-testing`: in-process, persistent cookie jar, JSON/form helpers) |
| `flask routes` / `flask new` | `hive` CLI (`hive-cli`) |

---

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| [`crates/hive`](crates/hive) | Facade crate re-exporting all enabled components via `hive::prelude::*` |
| [`crates/hive-core`](crates/hive-core) | `App`, `Blueprint`, Flask-converter router, `url_for`, extractors, `IntoResponse`, hooks, `G`, `Config`, `HttpError`, Hyper 1.x server |
| [`crates/hive-macros`](crates/hive-macros) | Proc-macros: `#[route]`, `#[get]`, `#[post]`, `#[put]`, `#[delete]`, `#[patch]`, `#[head]` |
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
