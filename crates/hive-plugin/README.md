# hive-plugin

Make a plugin that people upload in the admin panel of a Hive app. It is one `.wasm` file, that runs in a
sandbox and can only do what its description asks for.

[`examples/uploaded-plugin`](../../examples/uploaded-plugin) is a complete one, with tests.

## Start

```sh
rustup target add wasm32-unknown-unknown
cargo new --lib my-plugin
```

`Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
hive-plugin = { git = "https://github.com/NickHemeryckeHevan/hive" }

[profile.release]
opt-level = "s"
lto = true
panic = "abort"
strip = "debuginfo"
```

`plugin.json`, beside it:

```json
{
  "hive": 1,
  "key": "counter",
  "name": "Order counter",
  "version": "1.0.0",
  "about": "Counts the orders.",
  "events": ["order.created"],
  "screen": "Orders"
}
```

`src/lib.rs`:

```rust
use hive_plugin::{App, Plugin, Result, Screen, Value};

#[derive(Default)]
struct Counter;

hive_plugin::export!(Counter, "plugin.json");

impl Plugin for Counter {
    fn event(&self, app: &App, _name: &str, _order: &Value) -> Result<()> {
        app.add("orders", 1.0).map(drop)
    }

    fn screen(&self, app: &App) -> Result<Screen> {
        let orders = app.get("orders")?.as_f64().unwrap_or_default();
        Ok(Screen::new().text(format!("{orders} orders.")))
    }
}
```

`cargo build --release --target wasm32-unknown-unknown` makes the file to upload:
`target/wasm32-unknown-unknown/release/my_plugin.wasm`.

## The description

Only `hive`, `key`, `name` and `version` are needed. The panel shows what you ask for, so ask for no more than you use.

| Name | What it is |
| --- | --- |
| `hive` | Always `1`: the version of the agreement between Hive and plugins |
| `key` | The short name in addresses, and of its events. It stays the same in every version |
| `about`, `group`, `icon` | How it looks in the store. The icons are those of the panel, such as `cart` or `bell` |
| `settings` | What people fill in: `key`, `label`, `kind` (`text`, `long`, `secret`, `switch`, `choice`, `number` or `date`), and optionally `help`, `required`, `default`, `choices`, `min` and `max` |
| `hosts` | Where `App::fetch` may go, always with https: `api.example.com`, `*.example.com`, or `setting:url` for the address someone fills in at the setting `url` |
| `events` | What it wants to hear: `order.created`, `order.*`, or `*` for everything |
| `sends` | What `App::emit` may tell others, starting with your key: `{ "name": "counter.full", "about": "…" }` |
| `jobs` | Work that comes back: `{ "key": "tidy", "label": "Tidy up", "every": 3600 }`, in seconds, from 60 on |
| `routes` | Addresses under `/_p/<key>/`: `method` (`GET` or `POST`), `path`, and optionally `per_minute` for each visitor (otherwise 60) and `headers` it wants to read |
| `screen` | The name of its screen in the panel |
| `try_out` | `true` gives a button "Try it" |
| `costs_money` | `true` warns that using it costs money |

## Good to know

- Nobody verifies your plugin for vulnerabilities: that is up to you. The panel tells this to whoever installs it.
- Every call starts afresh. Keep things with `App::set`, not in a `static`.
- Two calls can run at the same time. Count with `App::add`, not with `get` and then `set`.
- Addresses are open to everyone. Check what comes in, such as the signature of a webhook.
- Pages have no scripts, no cookies and no link to who is logged in. Pass texts from others through `escape`.
- An event is told once. If your plugin fails, it doesn't come again.
- The app finds and erases what you keep about someone by itself, if their email address is in it.

| Limit | |
| --- | --- |
| The file | 4 MB |
| Memory | 32 MB |
| A page or a screen | 10 seconds, of which little can be computing |
| An event or "Try it" | 25 seconds |
| A job | 50 seconds |
| Requests to others | 20 per call, 10 seconds and 500 kB of text each |
| What it keeps | 1 MB, 5,000 names |
| A request to its addresses | 256 kB of text |

## Another language

Hive only looks at the file: anything that makes WebAssembly without WASI will do.

- The description is in a custom section named `hive-plugin`.
- It exports its `memory` and a function `hive_call(length: i32)`.
- It can import three functions from `hive`. `read(at: i32)` writes the text that waits to that place in the
  memory. `answer(at: i32, length: i32)` gives the answer. `ask(at: i32, length: i32) -> i32` asks the app something, and
  gives the length of the reply, which then waits.
- When `hive_call` starts, the question waits:
  `{"call": "event", "now": "2026-12-29T12:00:00Z", "seconds": 1798545600, "settings": {}, "with": {"name": "order.created", "data": {}}}`.
- Every answer, in both directions, is `{"ok": …}` or `{"error": "why"}`.

The source of this crate shows what goes in each of them.
