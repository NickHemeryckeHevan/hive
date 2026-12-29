//! Runs the code of an uploaded plugin (WebAssembly) in a sandbox.
//!
//! The code has memory of its own and nothing else: no files, no network, no environment, no
//! clock. It can only call three functions, and everything it wants goes through one of them as
//! a question in JSON, which is answered or refused here:
//!
//! - `hive.ask(at, length) -> length`: ask something. The answer waits to be read.
//! - `hive.read(at)`: copy the text that waits into the plugin's memory.
//! - `hive.answer(at, length)`: what the call gives back.
//!
//! The plugin itself has `hive_call(length)`: the text that waits then is what it should do.
//! Every call starts with fresh memory, so nothing stays from the visitor before.

use std::sync::Arc;
use std::time::{Duration, Instant};

use hive_core::http::Uri;
use hive_core::{Method, header, json};
use serde::Deserialize;
use serde_json::Value;
use tokio::runtime::Handle;
use wasmi::errors::ErrorKind;
use wasmi::{
    Caller, Config, EnforcedLimits, Engine, ExternType, Linker, Module, Store, StoreLimits,
    StoreLimitsBuilder, TrapCode, ValType,
};

use super::manifest::Manifest;
use super::shelf::Shelf;
use crate::outside::Outside;
use crate::plugin::Settings;

/// Where the file has its [`Manifest`].
const SECTION: &str = "hive-plugin";
const MOST_MEMORY: usize = 32 * 1024 * 1024;
/// Of one text that goes in or out.
const MOST_TEXT: usize = 1024 * 1024;
const MOST_ASKS: u32 = 1000;
const MOST_FETCHES: u32 = 20;
const MOST_EVENTS: usize = 50;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Work of the server for one question, and per byte, counted as if the plugin did it.
const ASK_COST: u64 = 5_000;
const BYTE_COST: u64 = 20;

/// The code of a plugin, checked and ready to run.
pub(crate) struct Sandbox {
    module: Module,
    linker: Linker<Inside>,
}

/// How much one call may do.
#[derive(Clone, Copy)]
pub(crate) struct Budget {
    /// Steps of the plugin; around a second for each 300 million, on an ordinary server.
    pub steps: u64,
    /// Time for everything, waiting for other servers too.
    pub time: Duration,
}

/// What a call can use, besides its own memory.
pub(crate) struct Means {
    pub manifest: Arc<Manifest>,
    pub shelf: Arc<Shelf>,
    pub outside: Arc<Outside>,
    pub settings: Arc<Settings>,
}

/// What a call gave.
#[derive(Debug)]
pub(crate) struct Done {
    pub value: Value,
    /// Events to send: their name and what happened.
    pub events: Vec<(String, Value)>,
}

/// Beside the memory of a plugin while it runs.
struct Inside {
    limits: StoreLimits,
    means: Means,
    handle: Handle,
    until: Instant,
    /// Text for the plugin to read.
    waiting: Vec<u8>,
    answer: Option<Vec<u8>>,
    events: Vec<(String, Value)>,
    asks: u32,
    fetches: u32,
}

/// A question of the plugin.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
enum Ask {
    Get {
        name: String,
    },
    /// `null` takes it away.
    Set {
        name: String,
        value: Value,
    },
    Add {
        name: String,
        by: f64,
    },
    Names {
        #[serde(default)]
        start: String,
    },
    Fetch {
        #[serde(default)]
        method: Option<String>,
        url: String,
        #[serde(default)]
        headers: Vec<(String, String)>,
        #[serde(default)]
        body: String,
    },
    Emit {
        name: String,
        data: Value,
    },
    Log {
        text: String,
    },
    Random {},
}

fn engine() -> Engine {
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .enforced_limits(EnforcedLimits::strict())
        .set_max_recursion_depth(1000)
        .wasm_multi_memory(false)
        .wasm_custom_page_sizes(false);
    Engine::new(&config)
}

impl Sandbox {
    /// Check the file and read what it says about itself. Nothing in it runs.
    pub fn open(file: &[u8]) -> Result<(Manifest, Self), String> {
        if !file.starts_with(b"\0asm") {
            return Err("This is not a plugin: a plugin is a .wasm file.".to_string());
        }
        let engine = engine();
        let module = Module::new(&engine, file)
            .map_err(|e| format!("The file is damaged, or not made for this: {e}."))?;
        let mut sections = module.custom_sections().filter(|s| s.name() == SECTION);
        let text = match (sections.next(), sections.next()) {
            (Some(one), None) => one.data().to_vec(),
            (None, _) => {
                return Err("This is not a plugin for Hive: there is no description in it.".into());
            }
            _ => return Err("There are two descriptions in it.".to_string()),
        };
        let manifest = Manifest::read(&text)?;

        for import in module.imports() {
            let known = import.module() == "hive"
                && match (import.name(), import.ty()) {
                    ("ask", ExternType::Func(f)) => {
                        f.params() == [ValType::I32; 2] && f.results() == [ValType::I32]
                    }
                    ("read", ExternType::Func(f)) => {
                        f.params() == [ValType::I32] && f.results().is_empty()
                    }
                    ("answer", ExternType::Func(f)) => {
                        f.params() == [ValType::I32; 2] && f.results().is_empty()
                    }
                    _ => false,
                };
            if !known {
                let name = format!("{}.{}", import.module(), import.name());
                let name: String = name
                    .chars()
                    .filter(char::is_ascii_graphic)
                    .take(80)
                    .collect();
                return Err(format!("It wants to use `{name}`, which plugins can't."));
            }
        }
        let starts = match module.get_export("hive_call") {
            Some(ExternType::Func(f)) => f.params() == [ValType::I32] && f.results().is_empty(),
            _ => false,
        };
        let has_memory = matches!(module.get_export("memory"), Some(ExternType::Memory(_)));
        if !starts || !has_memory {
            return Err("It has no `hive_call` or no `memory`.".to_string());
        }

        let mut linker = Linker::new(&engine);
        let wrong = |e: wasmi::errors::LinkerError| e.to_string();
        linker.func_wrap("hive", "ask", ask).map_err(wrong)?;
        linker.func_wrap("hive", "read", read).map_err(wrong)?;
        linker.func_wrap("hive", "answer", answer).map_err(wrong)?;
        Ok((manifest, Self { module, linker }))
    }

    /// Let the plugin do something. This blocks the thread until it is done or stopped.
    pub fn run(
        &self,
        what: &Value,
        budget: Budget,
        means: Means,
        handle: Handle,
    ) -> Result<Done, String> {
        let waiting = what.to_string().into_bytes();
        if waiting.len() > MOST_TEXT {
            return Err("this is too much for a plugin at once".to_string());
        }
        let limits = StoreLimitsBuilder::new()
            .memory_size(MOST_MEMORY)
            .table_elements(20_000)
            .instances(1)
            .memories(1)
            .tables(10)
            .trap_on_grow_failure(true)
            .build();
        let length = waiting.len() as i32;
        let inside = Inside {
            limits,
            means,
            handle,
            until: Instant::now() + budget.time,
            waiting,
            answer: None,
            events: Vec::new(),
            asks: 0,
            fetches: 0,
        };
        let mut store = Store::new(self.module.engine(), inside);
        store.limiter(|inside| &mut inside.limits);
        let ran = store.set_fuel(budget.steps).and_then(|()| {
            let instance = self
                .linker
                .instantiate_and_start(&mut store, &self.module)?;
            let call = instance.get_typed_func::<i32, ()>(&store, "hive_call")?;
            call.call(&mut store, length)
        });
        ran.map_err(|e| why(&e))?;
        let Inside { answer, events, .. } = store.into_data();

        #[derive(Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum Said {
            Ok(Value),
            Error(String),
        }
        let answer = answer.ok_or("it gave no answer")?;
        match serde_json::from_slice(&answer) {
            Ok(Said::Ok(value)) => Ok(Done { value, events }),
            Ok(Said::Error(text)) => Err(plain(&text, 300)),
            Err(_) => Err("its answer can't be read".to_string()),
        }
    }
}

/// Why it was stopped, in words for people.
fn why(error: &wasmi::Error) -> String {
    let limited = "stopped: it used too much memory".to_string();
    match error.kind() {
        ErrorKind::Memory(_) | ErrorKind::Table(_) | ErrorKind::Instantiation(_) => {
            return format!("stopped: {error}");
        }
        _ => {}
    }
    match error.as_trap_code() {
        Some(TrapCode::OutOfFuel) => "stopped: it was busy for too long".to_string(),
        Some(TrapCode::GrowthOperationLimited | TrapCode::OutOfSystemMemory) => limited,
        Some(TrapCode::StackOverflow) => "stopped: it kept calling itself".to_string(),
        Some(TrapCode::UnreachableCodeReached) => "it crashed".to_string(),
        Some(code) => format!("it crashed: {code}"),
        None => error.to_string(),
    }
}

/// One line without anything odd in it, for a log or a message.
pub(crate) fn plain(text: &str, most: usize) -> String {
    let clean = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    clean.take(most).collect()
}

// --- the three functions ---

fn stop(why: &str) -> wasmi::Error {
    wasmi::Error::new(why.to_string())
}

fn memory(caller: &Caller<'_, Inside>) -> Result<wasmi::Memory, wasmi::Error> {
    let memory = caller.get_export("memory").and_then(|e| e.into_memory());
    memory.ok_or_else(|| stop("it has no memory"))
}

/// Let the plugin pay for work that the server does for it.
fn pay(caller: &mut Caller<'_, Inside>, bytes: usize) -> Result<(), wasmi::Error> {
    let cost = ASK_COST + BYTE_COST * bytes as u64;
    let left = caller.get_fuel()?.checked_sub(cost);
    let left = left.ok_or_else(|| wasmi::Error::from(TrapCode::OutOfFuel))?;
    caller.set_fuel(left)
}

fn text(caller: &mut Caller<'_, Inside>, at: i32, length: i32) -> Result<Vec<u8>, wasmi::Error> {
    let (at, length) = (at as u32 as usize, length as u32 as usize);
    if length > MOST_TEXT {
        return Err(stop("stopped: it sent too much at once"));
    }
    pay(caller, length)?;
    let memory = memory(caller)?;
    let part = memory.data(&*caller).get(at..at + length);
    part.map(<[u8]>::to_vec)
        .ok_or_else(|| stop("it crashed: it pointed outside its memory"))
}

fn ask(mut caller: Caller<'_, Inside>, at: i32, length: i32) -> Result<i32, wasmi::Error> {
    let question = text(&mut caller, at, length)?;
    let inside = caller.data_mut();
    inside.asks += 1;
    if inside.asks > MOST_ASKS {
        return Err(stop("stopped: it asked too many things"));
    }
    let answer = match serde_json::from_slice(&question) {
        Ok(question) => inside.reply(question),
        Err(e) => Err(format!("this question can't be read: {e}")),
    };
    let mut answer = match answer {
        Ok(value) => json!({ "ok": value }).to_string(),
        Err(why) => json!({ "error": why }).to_string(),
    };
    if answer.len() > MOST_TEXT {
        answer = json!({ "error": "the answer is too large" }).to_string();
    }
    let length = answer.len();
    inside.waiting = answer.into_bytes();
    pay(&mut caller, length)?;
    Ok(length as i32)
}

fn read(mut caller: Caller<'_, Inside>, at: i32) -> Result<(), wasmi::Error> {
    let memory = memory(&caller)?;
    let (memory, inside) = memory.data_and_store_mut(&mut caller);
    let waiting = std::mem::take(&mut inside.waiting);
    let at = at as u32 as usize;
    match memory.get_mut(at..at + waiting.len()) {
        Some(room) => {
            room.copy_from_slice(&waiting);
            Ok(())
        }
        None => Err(stop("it crashed: it pointed outside its memory")),
    }
}

fn answer(mut caller: Caller<'_, Inside>, at: i32, length: i32) -> Result<(), wasmi::Error> {
    let answer = text(&mut caller, at, length)?;
    caller.data_mut().answer = Some(answer);
    Ok(())
}

impl Inside {
    fn reply(&mut self, ask: Ask) -> Result<Value, String> {
        let shelf = &self.means.shelf;
        match ask {
            Ask::Get { name } => Ok(shelf.get(&name)),
            Ask::Set { name, value } => shelf.set(&name, value).map(|()| Value::Null),
            Ask::Add { name, by } => shelf.add(&name, by),
            Ask::Names { start } => Ok(json!(shelf.names(&start))),
            Ask::Random {} => {
                let half = || uuid::Uuid::new_v4().simple().to_string();
                Ok(json!(half() + &half()))
            }
            Ask::Log { text } => {
                let key = &self.means.manifest.key;
                tracing::info!("plugin {key} says: {}", plain(&text, 500));
                Ok(Value::Null)
            }
            Ask::Emit { name, data } => {
                if !self.means.manifest.sends.iter().any(|e| e.name == name) {
                    return Err("this event is not in `sends` of plugin.json".to_string());
                }
                if self.events.len() >= MOST_EVENTS {
                    return Err("too many events at once".to_string());
                }
                self.events.push((name, data));
                Ok(Value::Null)
            }
            Ask::Fetch {
                method,
                url,
                headers,
                body,
            } => self.fetch(method.as_deref().unwrap_or("GET"), &url, headers, body),
        }
    }

    fn fetch(
        &mut self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: String,
    ) -> Result<Value, String> {
        self.fetches += 1;
        if self.fetches > MOST_FETCHES {
            return Err("too many requests at once".to_string());
        }
        let method = match method {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            _ => return Err("this method can't be used".to_string()),
        };
        let to = self.means.outside.address(url)?;
        if !self.means.may_reach(&to) {
            return Err("this host is not in `hosts` of plugin.json".to_string());
        }
        // Those belong to the connection.
        const OURS: &[&str] = &[
            "host",
            "connection",
            "content-length",
            "transfer-encoding",
            "te",
            "trailer",
            "upgrade",
            "keep-alive",
            "expect",
        ];
        let headers: Vec<(String, String)> = headers
            .into_iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        if headers.len() > 30 || headers.iter().any(|(n, _)| OURS.contains(&n.as_str())) {
            return Err("these headers can't be used".to_string());
        }
        let mut all: Vec<(&str, String)> = Vec::new();
        if !headers.iter().any(|(name, _)| name == "user-agent") {
            all.push(("user-agent", "hive-plugin".to_string()));
        }
        all.extend(headers.iter().map(|(n, v)| (n.as_str(), v.clone())));

        let left = self.until.saturating_duration_since(Instant::now());
        let outside = &self.means.outside;
        let sent = outside.send(method, &to, &all, body.into(), MOST_TEXT / 2);
        let answer = self
            .handle
            .block_on(async { tokio::time::timeout(left.min(FETCH_TIMEOUT), sent).await })
            .map_err(|_| "no answer in time".to_string())?
            .map_err(|problem| problem.text)?;
        let text = String::from_utf8(answer.body.to_vec())
            .map_err(|_| "the answer is not a text".to_string())?;
        let mut headers = serde_json::Map::new();
        for (name, value) in &answer.headers {
            if *name != header::SET_COOKIE
                && let Ok(value) = value.to_str()
            {
                headers.insert(name.to_string(), json!(value));
            }
        }
        Ok(json!({ "status": answer.status, "headers": headers, "body": text }))
    }
}

impl Means {
    /// Only what was said yes to: these hosts, and the address in a setting.
    fn may_reach(&self, to: &Uri) -> bool {
        let Some(host) = host_and_port(to) else {
            return false;
        };
        self.manifest.hosts.iter().any(|allowed| {
            if let Some(key) = allowed.strip_prefix("setting:") {
                let filled = self.outside.address(self.settings.get(key));
                return filled.is_ok_and(|uri| host_and_port(&uri).as_ref() == Some(&host));
            }
            let allowed = match allowed.contains(':') {
                true => allowed.clone(),
                false => format!("{allowed}:443"),
            };
            match allowed.strip_prefix('*') {
                Some(end) => host.ends_with(end),
                None => host == allowed,
            }
        })
    }
}

fn host_and_port(uri: &Uri) -> Option<String> {
    let host = uri.host()?.to_ascii_lowercase();
    Some(format!("{host}:{}", uri.port_u16().unwrap_or(443)))
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
mod tests;
