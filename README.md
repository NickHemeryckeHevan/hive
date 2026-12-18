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
async fn main() -> Result<(), HiveError> {
    App::new() // reads HIVE_* environment variables
        .with(SessionConfig::default()) // signed with HIVE_SECRET_KEY
        .with(Templates::from_dir("templates"))
        .register_blueprint(Blueprint::new("api").url_prefix("/api/v1"))
        .run("127.0.0.1:5000") // routes above register themselves
        .await
}
```

Run it with `hive run --debug`: it restarts when you change code, shows template edits at once and
puts error details on the page. `hive new myapp` makes a project like this.

---

## Writing handlers

- **URL values are arguments.** In `#[get("/posts/<int:year>/<slug>")]`, write
  `async fn post(year: i32, slug: String)`. A misspelled name is a compile error that lists
  the names the rule has.
- **`-> Reply`** lets a handler end with (or `return`) anything that makes a response: a string,
  `json!({...})`, `Json(value)`, `Html(...)`, `redirect(...)`, `(body, 201)`. `?` works on
  any error: like an uncaught exception in Flask it becomes a 500, and the details go to the log,
  not to the client (unless `DEBUG` is on). A panic in a handler, hook or error page also answers 500.
- **`abort!(404)`**, **`abort!(400, "bad {thing}")`** stop the request. For a missing value:
  `tasks.get(id).or_404()?`, `files.get("photo").or_abort(400, "Pick a photo")?`.
- **Several routes on one handler**: stack `#[get("/")]` and `#[get("/home")]`.
- **Request globals**: `request()` (method, uri, `header("x")`, `arg("q")`, `args::<T>()`, path
  values, endpoint, `remote_addr`), `g()`, `session()`, `state::<T>()`, `flash!`, `url_for!`, `render_template!`. They work in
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
  sets another status; without a number it handles every error), `#[teardown_request]` (always runs
  last, also when the visitor left). All take `blueprint = name`. They run after hooks added by components
  (so `session()` is ready); the order between several hook attributes is not fixed, so don't
  make one depend on another.
- Typed extractors (`Path<T>`, `Session`, `UrlFor`, `G`, `State<T>`, …) and closure-based
  `.add_route(...)` / `.before_request(|ctx| ...)` still work.

---

## Uploads, WebSockets, files

```rust
#[post("/photos")]
async fn upload(files: Files) -> Reply {
    let photo = files.get("photo").or_abort(400, "Pick a photo")?;
    let name = photo.save_in("uploads").await?; // safe name, never overwrites
    (json!({ "saved": name }), 201)
}

#[get("/photos/<path:name>")]
async fn photo(name: String) -> Reply {
    send_from_directory("uploads", &name).await? // streams, supports seeking in video
}

#[websocket("/chat/<room>")]
async fn chat(mut ws: WebSocket, room: String) -> Reply {
    ws.send(format!("Welcome to {room}")).await?;
    while let Some(msg) = ws.recv().await {
        ws.send(msg).await?;
    }
}
```

Uploads are held in memory while the request runs; `MAX_CONTENT_LENGTH` (16 MiB) limits them.

---

## Sessions and safety

- **The secret key** comes from `HIVE_SECRET_KEY` (make one with `openssl rand -hex 32`). Without it
  the app only starts with `DEBUG` on.
- **In the cookie or on the server**: by default the data sits in a signed cookie, which visitors can
  read and which must stay under 4 KB. `SessionConfig::default().store(FileStore::new("sessions"))`
  keeps it on the server (`MemoryStore` for tests, or your own `SessionStore`). Call
  `session().regenerate()` when someone logs in.
- **Other sites can't post to yours** with a visitor's cookies: browsers say where a request comes
  from, so forms need no token. List your own other origins in `TRUSTED_ORIGINS`.
  `SessionConfig::csrf(false)` turns this off, `.with(CsrfProtect)` adds it without sessions.
- **On https**, use `SessionConfig::default().secure(true)`.

---

## Admin panel (opt-in)

A panel like Django's to list, search, filter, sort, add, change and delete your own data. Switch on
the feature, describe your types, and connect them to where they are kept:

```toml
hive = { git = "https://github.com/NickHemeryckeHevan/hive", features = ["admin"] }
```

```rust
#[derive(Clone, Serialize, Deserialize, AdminModel)]
struct Task {
    id: i64,
    title: String,
    #[admin(choices("open", "busy", "done"))]
    status: String,
    #[admin(long, optional, help = "Markdown is fine")]
    notes: String,
    #[admin(hidden)]
    internal_code: Option<String>,
}

impl AdminStore<Task> for Db {
    async fn all(&self) -> Result<Vec<Task>, HttpError> { /* SELECT … */ }
    async fn get(&self, id: &str) -> Result<Option<Task>, HttpError> { /* … */ }
    async fn create(&self, task: Task) -> Result<(), HttpError> { /* … */ }
    async fn update(&self, id: &str, task: Task) -> Result<(), HttpError> { /* … */ }
    async fn delete(&self, id: &str) -> Result<(), HttpError> { /* … */ }
}

App::new()
    .with(SessionConfig::default())
    .with(Admin::new().title("My shop").model::<Task>(db)) // at /admin/
```

- **Storage**: Hive has no database of its own. `MemoryTable` keeps items in memory to try things out.
  For large tables also write `AdminStore::list`, so the database does the searching and paging.
- **Logging in**: as `admin` (or `HIVE_ADMIN_USER`) with `HIVE_ADMIN_PASSWORD`; with `DEBUG` on a
  password is made up and shown in the log. For your own accounts:
  `.login_with(|name, password| async move { … })`, or `.guard("/login", || async { … })` to use your
  own login page. Everyone who gets in can change everything in the panel.
- **Field options**: `#[admin(id)]`, `id, manual`, `title`, `label = "…"`, `help = "…"`, `long`,
  `optional`, `readonly`, `hidden`, `date`, `datetime`, `choices("a", "b")`. On the struct: `name`,
  `plural`, `readonly`.
- `abort!(400, "That title is taken")` in your store shows that text above the form.

---

## Configuration

`App::new()` reads these from the environment with `HIVE_` in front (`HIVE_DEBUG=1`);
`.config(Config::from_toml_file("app.toml")?)` reads a file. Call `.config(...)` before `.with(...)`.

| Name | Meaning | Default |
| :--- | :--- | :--- |
| `DEBUG` | Show error details, reload templates, log every request. Never in production | off |
| `SECRET_KEY` | Signs the session cookie | |
| `MAX_CONTENT_LENGTH` | Largest request body, in bytes | 16 MiB |
| `TRUSTED_PROXIES` | How many reverse proxies are in front; needed for the right `remote_addr` | 0 |
| `TRUSTED_ORIGINS` | Other origins that may post or open WebSockets here (comma-separated) | |
| `ADMIN_USER`, `ADMIN_PASSWORD` | Login of the admin panel, if you use it | `admin`, none |
| `HEADER_TIMEOUT`, `BODY_TIMEOUT` | Seconds a client may keep the server waiting | 30 |
| `SHUTDOWN_TIMEOUT` | Seconds running requests get to finish on Ctrl+C or SIGTERM | 30 |
| `HIVE_HOST`, `HIVE_PORT` | Replace the address given to `.run(...)` (environment only) | |

---

## Differences from Flask

- Two handlers for the same URL and method, or with the same name, are an error at startup.
- An error page keeps the status of its error; in Flask it would be 200 unless you set it.
- `<path:...>` can be used once per rule, and `<...>` fills the whole part between two slashes.

---

## Flask → Hive Mapping

| Flask | Hive |
| :--- | :--- |
| `Flask(__name__)` | `App::new()` |
| `@app.route("/users/<int:id>")` + `def user(id)` | `#[get("/users/<int:id>")]` + `async fn user(id: i64) -> Reply` |
| `@bp.route(...)` | `#[get("/...", blueprint = api)]` + `Blueprint::new("api").url_prefix("/api")` |
| `request`, `request.args.get("q")` | `request()`, `request().arg("q")` |
| `request.form` / `request.get_json()` | `form: Form<T>` / `body: Json<T>` arguments |
| `request.files["photo"]`, `secure_filename` | `files: Files`, `files.get("photo")`, `photo.safe_name()` |
| `request.remote_addr` | `request().remote_addr` |
| `ProxyFix(app, x_for=1)` | `HIVE_TRUSTED_PROXIES=1` |
| `g` | `g()` |
| `session["user"] = name`, `flash(...)` | `session().set("user", name)?`, `flash!("success", "...")` |
| `abort(404)` | `abort!(404)` |
| `return {"ok": True}`, `return body, 201` | `json!({"ok": true})`, `(body, 201)` |
| `redirect(url_for("index"))` | `redirect(url_for!("index"))` |
| `render_template("x.html", title=t)` | `render_template!("x.html", title = t)` |
| `@app.before_request` / `after_request` / `teardown_request` / `errorhandler(404)` | `#[before_request]` / `#[after_request]` / `#[teardown_request]` / `#[errorhandler(404)]` |
| `@app.template_filter()` | `Templates::from_dir(...).configure(\|env\| env.add_filter("euro", euro))` |
| Flask-Admin, Django's `admin.site.register(Task)` | `Admin::new().model::<Task>(store)` |
| `@sock.route("/echo")` (Flask-Sock) | `#[websocket("/echo")]` |
| Flask-Session, Flask-WTF's `CSRFProtect` | `SessionConfig::store(...)`, on by default with sessions |
| `static_folder` / `send_from_directory` | `hive-static`: `send_from_directory`, `send_file`: streaming, ranges, ETag/`304`, traversal defense |
| `app.test_client()` | `TestClient::new(app)` (`hive-testing`: in-process, persistent cookie jar, JSON/form/upload helpers); `TestServer` for a real port |
| `flask run --debug`, `flask routes` | `hive run --debug`, `hive routes` (`hive-cli`) |

---

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| [`crates/hive`](crates/hive) | Facade crate re-exporting all enabled components via `hive::prelude::*` |
| [`crates/hive-core`](crates/hive-core) | `App`, `Blueprint`, Flask-converter router, `url_for`, extractors, `IntoResponse`, hooks, `G`, `Config`, `HttpError`, Hyper 1.x server |
| [`crates/hive-macros`](crates/hive-macros) | Proc-macros: `#[route]`, `#[get]`, `#[post]`, `#[put]`, `#[delete]`, `#[patch]`, `#[head]`, `#[websocket]`, `#[before_request]`, `#[after_request]`, `#[teardown_request]`, `#[errorhandler]` |
| [`crates/hive-session`](crates/hive-session) | Signed cookie sessions, sessions in memory, files or your own `SessionStore`, key rotation, flash messages |
| [`crates/hive-templates`](crates/hive-templates) | MiniJinja template engine with autoescaping and Flask-style context globals |
| [`crates/hive-static`](crates/hive-static) | Static files, `send_from_directory` and `send_file` with ranges, ETag & path-traversal protection |
| [`crates/hive-ws`](crates/hive-ws) | WebSocket routes |
| [`crates/hive-admin`](crates/hive-admin) | Admin panel, only with the feature `admin` |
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
docker run --rm -p 5000:5000 \
  -e HIVE_SECRET_KEY="$(openssl rand -hex 32)" -e HIVE_ADMIN_PASSWORD=choose-one hive-demo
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
HIVE_DEBUG=1 cargo run --bin hive-demo

# Use the Hive CLI
cargo run --bin hive -- --help
```

---

## License

Dual-licensed under MIT or Apache-2.0.
