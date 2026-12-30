# Hive

A modular, **Flask-inspired async Rust backend framework** built directly on `tokio` and `hyper` 1.x.

Hive brings the core concept behind Flask to idiomatic Rust: a small, approachable core with composable Blueprints, request lifecycle hooks, signed sessions, Jinja2-compatible templates, checked input with automatic API docs and a TypeScript client, a database helper, background jobs, an in-process test client, and a developer CLI—all opt-in via Cargo crates and feature flags.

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
puts error details on the page. `hive new myapp` makes a complete project: an API
with docs, a SQLite database, a nightly job, tests and a Dockerfile. With `--postgres` it uses Postgres, and a
`compose.yaml` that starts the database, or the app and the database together.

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

## Safe and fast by default

One line each; take what you need.

```rust
App::new()
    .with(RequestLog)                               // method, path, status, time and id of each request
    .with(Health::new())                            // /health and /health/ready, for load balancers
    .with(SecurityHeaders::new().https())           // nosniff, no framing, HSTS; .csp("…") for a policy
    .with(Compression)                              // brotli or gzip
    .with(Cors::allow("https://app.example.com"))   // a frontend on another address
    .with(RateLimit::per_minute(600))
    .with(RateLimit::per_minute(5).path("/login").method(Method::POST))
```

- **CORS**: `.and("https://*.example.com")` adds more. With `DEBUG` on, `localhost` on any port may
  call too, so a Vite dev server just works. Error answers get the headers as well. Named sites may
  also post with cookies, but browsers only send those between addresses of the same site
  (`app.example.com` and `api.example.com`) unless you change `SameSite`. `Cors::allow_any()` is
  for public data and never works with cookies.
- **Rate limits** count per visitor (an IPv6 network counts as one), or by what you choose:
  `.by(|req| req.header("x-key").map(str::to_string))`. Each server counts for itself. Behind a
  proxy set `TRUSTED_PROXIES`, or all visitors look like one.
- **Request ids**: every answer has an `x-request-id`; it is in the log lines and in the JSON of a
  500. `HIVE_LOG_FORMAT=json` writes logs for a log service.
- **Readiness**: `.health_check("mail", || async { … })` adds your own check to `/health/ready`. The
  database adds itself.

---

## Checked input, API docs and a TypeScript client

Describe your types once:

```rust
/// A task to do.
#[derive(Serialize, Deserialize, Schema)]
struct NewTask {
    #[check(not_blank, max_length = 200)]
    title: String,
    #[check(email)]
    owner: Option<String>,
    #[check(min = 1, max = 5)]
    priority: u8,
}

/// Add a task.
#[post("/tasks", blueprint = api)]
async fn add_task(new: Json<NewTask>) -> Reply<Created<Task>> {
    // Only called with good input.
    Created(db().insert("tasks", &*new).await?)
}
```

- **Bad input** answers 422 with a problem per field, ready to show in a form:
  `{"error": "…", "fields": {"title": "is required"}, "status": 422}`. It works for `Json`, `Form`,
  `Query`, `args()` and `files.form()`, also in lists and nested types.
- **Checks**: `min`, `max`, `min_length`, `max_length`, `not_blank`, `email`, `url`,
  `one_of("a", "b")`, `with = my_function`; `message = "…"` replaces the text. Compare fields with
  `#[check(with = my_function)]` on the struct. From a handler: `return Err(invalid("title", "is taken"))`.
- **API docs**: `.with(ApiDocs::new().only("/api"))` puts a page at `/docs/` where you can read and
  try every route, and OpenAPI at `/docs/openapi.json`. Doc comments become the explanation. Only
  with `DEBUG` on, unless you add `.public()`. Leave a route out with `#[get("/x", docs = false)]`.
- **TypeScript**: `hive types web/src/api.ts` writes a client with all types;
  `hive run --debug --types web/src/api.ts` keeps it up to date while you work, and
  `hive types web/src/api.ts --check` fails in CI when it is old.

```ts
import { api, ApiError } from "./api";
try {
  const task = await api.addTask({ title: "Water the plants", priority: 1 });
} catch (e) {
  if (e instanceof ApiError) show(e.fields.title);
}
```

- **Say what a route returns** with `Reply<Json<Task>>`, `Reply<Created<Task>>` (201) or `Reply<()>`.
  A plain `-> Reply` still works, but the docs can't know what comes out.

---

## Database (opt-in)

Features `sqlite` and `postgres`. SQL in, your own structs out:

```rust
App::new().with(Db::from_env().migrations(migrations!("migrations"))) // DATABASE_URL

let open: Vec<Task> = db().all("SELECT * FROM tasks WHERE done = $1", params![false]).await?;
let task: Option<Task> = db().one("SELECT * FROM tasks WHERE id = $1", params![id]).await?;
let count: i64 = db().value("SELECT COUNT(*) FROM tasks", params![]).await?;
let task: Task = db().insert("tasks", &new).await?;
let task: Option<Task> = db().update("tasks", id, &changes).await?;

let tx = db().begin().await?; // undone unless you commit, also after a `?`
tx.run("UPDATE tasks SET done = $1", params![true]).await?;
tx.commit().await?;
```

- **Addresses**: `sqlite:data/app.db`, `sqlite::memory:`, `postgres://user:password@host/name`.
  For a Postgres with its own certificate add `?sslmode=require&sslrootcert=file.pem`.
- **Migrations**: `migrations/001-tasks.sql`, `002-….sql`, built into the program and run once each,
  in order, before the server starts. Never change one that ran; add a new file. Several servers
  may start at the same time.
- Values always go through `params!`, so they can't change the query. `$1` works in both databases.
- Use `err.is_duplicate()` for "already exists".
- `db().look(sql, 200, limit)` answers a question that a person typed, and can't change anything.

**MongoDB**: feature `mongodb`, with the official driver. `App::new().with(Mongo::from_env())` opens `MONGODB_URL`, and then
`mongo().collection("plants")`. See [`crates/hive-mongo`](crates/hive-mongo/README.md).

**Cache**: feature `cache`, or `redis` to share it between servers. See [`crates/hive-cache`](crates/hive-cache/README.md).

```rust
App::new().with(Cache::from_env()) // the Redis in REDIS_URL, or else memory

let text: String = cache().get_or("weather", ten_minutes, || async { slow().await }).await?;
```

---

## Background work, jobs and live events

```rust
background(async { send_statistics().await }); // after the answer; a restart loses it

#[job] // feature `jobs`: waits in the database, tried again when it fails
async fn welcome(email: String) -> Reply<()> { … }
welcome::queue(user.email).await?;             // or ::later(delay, …), ::queue_in(&tx, …)

#[every("5m")]
async fn refresh_prices() -> Reply<()> { … }

#[daily("03:00")] // UTC
async fn clean_up() -> Reply<()> { … }

App::new().with(Db::from_env()).with(Jobs::new()) // .workers(4)
```

- **Jobs run at least once**: if a server dies halfway, another one starts the job again. Make them
  safe to repeat. After five tries (`#[job(tries = 3)]`) a job stays in the table `hive_jobs` as
  `failed`, with its error, for 30 days. `queue_in(&tx, …)` only counts if the transaction does.
- **Schedules** run on one server at a time when there is a database.
- On Ctrl+C or SIGTERM the server waits for running work (`SHUTDOWN_TIMEOUT`).

Live updates to the browser (`new EventSource("/news")`):

```rust
#[get("/news")]
async fn news() -> Events { state::<Live>().events() } // App::new().state(Live::new())

state::<Live>().send("task", &task); // to everyone listening to this server

#[get("/progress")]
async fn progress() -> Events {
    Events::new(|mut out| async move {
        for step in 1..=10 { out.send(&step).await?; }
        Ok(())
    })
}
```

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
hive = { git = "https://github.com/NickHemeryckeHevan/hive", tag = "v0.1.0", features = ["admin"] }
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

impl AdminStore<Task> for Tasks {
    async fn all(&self) -> Result<Vec<Task>, HttpError> { /* SELECT … */ }
    async fn get(&self, id: &str) -> Result<Option<Task>, HttpError> { /* … */ }
    async fn create(&self, task: Task) -> Result<(), HttpError> { /* … */ }
    async fn update(&self, id: &str, task: Task) -> Result<(), HttpError> { /* … */ }
    async fn delete(&self, id: &str) -> Result<(), HttpError> { /* … */ }
}

App::new()
    .with(SessionConfig::default())
    .with(Admin::new().title("My shop").model::<Task>(Tasks)) // at /admin/
```

- **Storage**: the panel uses whatever you keep things in. `MemoryTable` keeps items in memory to try things out.
  For large tables also write `AdminStore::list`, so the database does the searching and paging.
- **Logging in**: as `admin` (or `HIVE_ADMIN_USER`) with `HIVE_ADMIN_PASSWORD`; with `DEBUG` on a
  password is made up and shown in the log. For your own accounts:
  `.login_with(|name, password| async move { … })`, or `.guard("/login", || async { … })` to use your
  own login page. Everyone who gets in can change everything in the panel.
- **Field options**: `#[admin(id)]`, `id, manual`, `title`, `label = "…"`, `help = "…"`, `long`,
  `optional`, `readonly`, `hidden`, `date`, `datetime`, `choices("a", "b")`. On the struct: `name`,
  `plural`, `readonly`, and `no_add` when items only come from somewhere else.
- **The first screen** has a cell for every model. On the struct: `icon = "cart"`, `group = "Shop"`,
  and `waiting("status", "new")` for a badge that counts those items (write `AdminStore::waiting` to
  let the database count). A page of your own gets a cell with
  `.cell(Cell::new("reports", "Reports").url("/reports"))`.
- `abort!(400, "That title is taken")` in your store shows that text above the form.

### Who draws the panel

By default Hive does, with plain HTML and a little CSS; there is no build step, and it works without
JavaScript. The same panel also exists as a component for React, Vue, Svelte and Angular, so you can add
screens and field editors of your own:

```bash
hive admin front            # which frontend does this project have?
hive admin front --write    # put the panel in it, and tell which two lines to add
```

```rust
Admin::new().front(Front::app("web/dist-admin/admin.html"))
```

```tsx
<HiveAdmin screens={{ report: StockReport }} fields={{ 'orders.status': StatusEditor }} />
```

A screen belongs to the cell with that key; a field editor to a field, or to a field of one model.
The files are yours after that; `--force` replaces them with newer ones. They use the JSON
below `/admin/api/`, which has the same rules as the pages, and which your screens can use as well.
Every front has a small example: [`examples/admin`](examples/admin).

### Plugins

Extra features that people switch on in the panel. They are part of your program:

```rust
use hive::hive_admin::plugins::{Maintenance, Redirects, SignIn, Undo, Webhook};

Admin::new()
    .plugin(Redirects::new())
    .plugin(Maintenance::new())
    .plugin(Undo::new())
    .plugin(Webhook::new()) // feature `admin-webhook`
    .plugin(SignIn::new()) // feature `admin-sign-in`
    .event("order.created", "Someone ordered") // for lists to choose from
```

Tell them what happens with `admin().event("order.created", &order)`. A plugin of your own only has
to say its name; everything else is there if you need it. A complete one:

```rust
use std::collections::BTreeSet;
use std::sync::Mutex;

use hive::hive_admin::{Ctx, Event, Found, Need, Plugin, PluginInfo, Route, Setting};
use hive::prelude::*;

#[derive(Default)]
struct Newsletter(Mutex<BTreeSet<String>>); // yours would keep them in a database

impl Plugin for Newsletter {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("newsletter", "Newsletter")
            .about("Collects email addresses.")
            .setting(Setting::number("most", "At most").min(1.0).default("1000"))
    }
    fn needs(&self) -> Vec<Need> {
        vec![Need::ReadsPeople]
    }
    fn events(&self) -> Vec<Event> {
        vec![Event::new("newsletter.joined", "Someone signed up")]
    }
    fn routes(&self) -> Vec<Route> {
        vec![Route::post("join").per_minute(5)] // POST /_p/newsletter/join
    }
    async fn on_route(&self, ctx: &Ctx, _path: &str, req: Request) -> Reply {
        let email: String = req.json().await?;
        let mut all = self.0.lock().unwrap();
        if all.len() as f64 >= ctx.number("most").unwrap_or(1000.0) {
            abort!(409, "The list is full");
        }
        ctx.emit("newsletter.joined", &email);
        all.insert(email);
        Ok("Welcome!".into_response())
    }
    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let found = self.0.lock().unwrap().contains(email);
        Ok(Vec::from_iter(found.then(|| {
            Found::new("Newsletter", json!({ "email": email }))
        })))
    }
    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        Ok(self.0.lock().unwrap().remove(email).into())
    }
}
```

| Write | For |
| :--- | :--- |
| `info` | Name, group, icon and settings: `text`, `long`, `secret`, `switch`, `choice`, `number`, `date` |
| `needs` | What to know before switching it on: `ReadsPeople`, `SendsTo`, `CostsMoney`, `LoadsInBrowser`, `PublicPages` |
| `missing`, `check` | Why it can't work yet, and what is wrong with the settings |
| `try_out` | The button "Try it" |
| `on_request` | Answer a request before the site does |
| `routes`, `on_route` | Public addresses below `/_p/<key>/`, with a limit per visitor |
| `head`, `page_head`, `widget` | Tags for every page or for one, and data for your frontend, each with the consent it needs |
| `jobs`, `run_job` | Work that comes back, with a time limit; two runs never overlap |
| `on_event`, `events`, `ctx.emit` | Hear what happens, and tell it |
| `health` | A warning in the store, counted on the first screen |
| `screen`, `on_panel` | A screen of its own, of texts, tables, and pages you make yourself (`Screen::page`) |
| `find_person`, `erase_person` | Privacy: "Find a person" in the store asks them all |

- **Safe to switch off**: nothing of a plugin runs while it is off, and never on the pages of the
  panel. Only its answers about a person, and "Try it", also work then.
- **Who**: everyone in the panel may change plugins, unless you add
  `.full_rights(|name| async move { name == "lena" })`.
- **Kept** in `data/admin-plugins.json` (or `ADMIN_PLUGINS_FILE`), which only the app can read; in
  Docker put it on a volume. Or write your own `PluginStore`. The last 10 settings of each plugin are
  kept to put back, *with their secrets*: withdraw a leaked key at the service it is for. Every change is
  in a list: who, when and what, without values. Several servers each read it when they start.
- **Browser**: hosts that are declared with `LoadsInBrowser` are added to the `Content-Security-Policy`
  of the site while the plugin is on; scripts from other hosts are left out. What needs consent is only in
  `/_p/browser.json`. Hive has no cookie banner: your frontend asks, and then loads it.
- **Jobs** run in the server itself, each server its own. For work that must not get lost use `#[job]`.
- **Webhook**: posts events as JSON to an https address on the public internet. To check that one is
  real, compare `Hive-Signature` with `sha256=` and the hexadecimal HMAC-SHA256, with your secret as
  the key, of the `Hive-Timestamp` header, a dot and the body; and refuse old timestamps.

#### Undo

`Undo` puts a button next to "Product “Fern” was deleted.", and adds the screen "History": who added,
changed or deleted what, with the same button, for 30 days or as long as people choose.

- It never throws later work away. If someone changed the same field since then, it says so and does nothing.
- What your own store does after a delete depends on the store. Normally the item is added again, so
  it can get a new number. Write `comes_back` and `put_back` in your `AdminStore` to give it the old one, or
  answer `ComesBack::Never` if more is lost than the item itself. To undo adding something, write
  `add`, which gives the id of the new item. `MemoryTable` and Hexashop do all of this.
- Forms are not brought back, as their answers are deleted with them. Changes to the design of a form,
  and what the site itself changes, are not in the history.
- The copies are in `data/admin-history.json` (or `Undo::at("…")`), which only the app can read; in
  Docker put it on a volume. They hold hidden fields too. "Find a person" finds and erases them. Several
  servers each keep their own.

#### Logging in with Google or Microsoft

`SignIn` adds those buttons to the login page, next to the name and password. In the panel you fill in the
address of the site, a client ID and secret of Google, Microsoft or both, and who may come in: a line for
each address, or `@example.com` for everyone of that company. The settings show which redirect address
to give Google and Microsoft.

- Whoever is taken off the list is out at once, also when logged in.
- Only people on the second list can change plugins, and with that both lists. Your own `full_rights`
  goes first, if you have it.
- An address belongs to the first account that logs in with it. If a colleague gets the address of someone who
  left, take it off the list, save, and add it again.
- For Microsoft you fill in your own organization, so accounts of others never get in. For Google,
  `@example.com` only counts for accounts that Google says belong to that company.
- It does nothing together with `.guard(…)`, where the login page is yours.

#### Plugins that people upload

With the feature `admin-uploads`, people with full rights can add a plugin in the panel, without
building your program again:

```rust
Admin::new().uploads(Uploads::new("data/plugins")) // the folder for their files; in Docker on a volume
```

A plugin is one `.wasm` file. After the upload it does nothing: the panel first shows what it asks
for, a line for each thing ("Sends data to api.example.com"), and someone has to say yes. That
yes is for that one file. A new version waits again, with what is new marked, while the old one goes on.

It runs in a sandbox, so it has no access to your files, your database, your other plugins or your
network. It can hear events, answer addresses under `/_p/<key>/`, run jobs, send requests to the hosts it
named, keep up to 1 MB, and show a screen in the panel. It can't put anything on the pages of your
site; for that, make a plugin in your own code. What is too slow or too big is stopped.

> **Plugins from others are not verified.** Nobody at Hive checks them for vulnerabilities. A hole or a bad
> intention in one can leak what it sees, answer your visitors with something harmful, or cause trouble in your
> app and on your frontend. You install them at your own risk; the panel says so too.

The sandbox limits what a plugin can reach, not what it does with what you give it: one that hears
your orders and may send data to its maker can send your orders there. So read what it asks for.

To make one, see [`crates/hive-plugin`](crates/hive-plugin/README.md).

#### Hexashop, a small shop

With the feature `shop`, and `sqlite` or `postgres`, the panel gets products, orders and discount codes, and
your frontend a cart to order with:

```rust
Hexashop::new(db.clone()).panel(Admin::new())
```

People pay with Mollie, Stripe, a bank transfer or when they get their order. See
[`crates/hexashop`](crates/hexashop/README.md).

#### Ready-made plugins

Each is a feature of its own: `forms` that people make in the panel, `seo`, `backup`, `cookies`, `privacy`, `images` that load fast,
`languages`, `calendar`, `mail`, `newsletter`, `test-copy`, `staging` for comments of clients on a board, and `tables` to look in the database. See
[`crates/hive-extras`](crates/hive-extras/README.md).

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
| `ADMIN_PLUGINS_FILE` | Where the panel keeps which plugins are on, and their settings | `data/admin-plugins.json` |
| `HEADER_TIMEOUT`, `BODY_TIMEOUT` | Seconds a client may keep the server waiting | 30 |
| `SHUTDOWN_TIMEOUT` | Seconds running requests get to finish on Ctrl+C or SIGTERM | 30 |
| `DATABASE_URL` | Which database `Db::from_env()` opens (environment only, without `HIVE_`) | |
| `MONGODB_URL`, `REDIS_URL` | The same for `Mongo::from_env()` and `Cache::from_env()` | |
| `HIVE_LOG_FORMAT` | `json` for logs a machine reads (environment only) | text |
| `HIVE_HOST`, `HIVE_PORT` | Replace the address given to `.run(...)` (environment only) | |

`hive run`, `hive types` and `hive openapi` also read a `.env` file in the folder of the app.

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
| Flask-CORS, Flask-Limiter, Flask-Talisman, Flask-Compress | `Cors`, `RateLimit`, `SecurityHeaders`, `Compression` |
| Marshmallow / Pydantic + flask-smorest / FastAPI's `/docs` | `#[derive(Schema)]` + `ApiDocs` |
| Flask-SQLAlchemy, Flask-Migrate | `Db` with plain SQL, `migrations!` |
| Celery, APScheduler | `#[job]`, `#[every("5m")]`, `#[daily("03:00")]` |
| `static_folder` / `send_from_directory` | `hive-static`: `send_from_directory`, `send_file`: streaming, ranges, ETag/`304`, traversal defense |
| `app.test_client()` | `TestClient::new(app)` (`hive-testing`: in-process, persistent cookie jar, JSON/form/upload helpers); `TestServer` for a real port |
| `flask run --debug`, `flask routes` | `hive run --debug`, `hive routes`, `hive types`, `hive openapi` (`hive-cli`) |

---

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| [`crates/hive`](crates/hive) | Facade crate re-exporting all enabled components via `hive::prelude::*` |
| [`crates/hive-core`](crates/hive-core) | `App`, `Blueprint`, Flask-converter router, `url_for`, extractors, `IntoResponse`, hooks, `G`, `Config`, `HttpError`, CORS, limits, health checks, events, Hyper 1.x server |
| [`crates/hive-macros`](crates/hive-macros) | Proc-macros: `#[route]`, `#[get]`, `#[post]`, `#[put]`, `#[delete]`, `#[patch]`, `#[head]`, `#[websocket]`, `#[before_request]`, `#[after_request]`, `#[teardown_request]`, `#[errorhandler]`, `#[derive(Schema)]`, `#[job]`, `#[every]`, `#[daily]`, `migrations!` |
| [`crates/hive-extras`](crates/hive-extras) | Forms, SEO, backups, a newsletter, a calendar and more, as plugins of the admin panel |
| [`crates/hive-session`](crates/hive-session) | Signed cookie sessions, sessions in memory, files or your own `SessionStore`, key rotation, flash messages |
| [`crates/hive-templates`](crates/hive-templates) | MiniJinja template engine with autoescaping and Flask-style context globals |
| [`crates/hive-static`](crates/hive-static) | Static files, `send_from_directory` and `send_file` with ranges, ETag & path-traversal protection |
| [`crates/hive-ws`](crates/hive-ws) | WebSocket routes |
| [`crates/hive-admin`](crates/hive-admin) | Admin panel, only with the feature `admin` |
| [`crates/hive-plugin`](crates/hive-plugin) | To make a plugin that people upload in the admin panel |
| [`crates/hexashop`](crates/hexashop) | A small shop as a plugin of that panel, only with the feature `shop` |
| [`crates/hive-compress`](crates/hive-compress) | Brotli and gzip |
| [`crates/hive-docs`](crates/hive-docs) | API docs page, OpenAPI and the TypeScript client |
| [`crates/hive-db`](crates/hive-db) | SQLite and Postgres, only with the features `sqlite` and `postgres` |
| [`crates/hive-mongo`](crates/hive-mongo) | MongoDB, only with the feature `mongodb` |
| [`crates/hive-cache`](crates/hive-cache) | Remember things in memory or Redis, only with the features `cache` and `redis` |
| [`crates/hive-jobs`](crates/hive-jobs) | Queue and schedules, only with the feature `jobs` |
| [`crates/hive-testing`](crates/hive-testing) | In-process `TestClient` with persistent cookie jar and response assertions |
| [`crates/hive-cli`](crates/hive-cli) | Developer CLI (`hive new`, `hive run`, `hive routes`, `hive types`, `hive openapi`, `hive admin front`) |
| [`examples/demo`](examples/demo) | Full demo app combining Blueprints, hooks, sessions, flash messages, MiniJinja templates, and static assets |
| [`examples/admin`](examples/admin) | The admin panel with plugins, on made-up data; `admin-react`, `admin-vue`, `admin-svelte` and `admin-angular` are its other fronts |
| [`examples/uploaded-plugin`](examples/uploaded-plugin) | A plugin to upload in that panel |

---

## Docker & Cargo Chef

Hive ships with a ready-to-use multi-stage `Dockerfile` powered by **`cargo-chef`**, caching compiled dependencies separately from application source changes:

```bash
# Build the container image (dependencies cached via cargo-chef)
docker build -t hive-demo .

# Also test the database parts on Postgres (each test makes its own database there)
HIVE_TEST_POSTGRES=postgres://postgres:hive@127.0.0.1:5432/postgres cargo test -p hive-db -p hive-jobs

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

## Branches

- **`stable`**: the last release. Use this one, or a tag such as `v0.1.0`.
- **`dev`**: the next release, tested but still changing.
- **`experimental`**: new ideas that may break or disappear.

Want to help? See [CONTRIBUTING.md](CONTRIBUTING.md). Found a security problem? See [SECURITY.md](SECURITY.md).

---

## License

[MIT](LICENSE): use it, change it and sell it, for anything you like. The one condition: keep the copyright notice and the license text with every copy.

The packages that Hive is built on have licenses of their own. They are permissive too, and most also ask you to keep their notice.
