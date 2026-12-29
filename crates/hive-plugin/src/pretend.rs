//! An app for tests, that is only in memory.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Deref;
use std::rc::Rc;

use serde_json::{Value, json};

use crate::{Answer, App, Door};

/// What a plugin sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    /// A request, as [`Fetch`](crate::Fetch) would be in JSON.
    Fetch(Value),
    Event(String, Value),
}

#[derive(Default)]
struct Memory {
    kept: BTreeMap<String, Value>,
    /// To give to the next requests.
    answers: Vec<Answer>,
    sent: Vec<Sent>,
}

/// An [`App`] for tests: it keeps things in memory, and doesn't really send anything.
///
/// It doesn't look at `plugin.json`. A real app also refuses hosts and events that aren't there.
pub struct Pretend {
    app: App,
    memory: Rc<RefCell<Memory>>,
}

struct Inside(Rc<RefCell<Memory>>);

impl Default for Pretend {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for Pretend {
    type Target = App;

    fn deref(&self) -> &App {
        &self.app
    }
}

impl Pretend {
    pub fn new() -> Self {
        let memory = Rc::new(RefCell::new(Memory::default()));
        let app = App {
            now: "2026-12-29T12:00:00Z".to_string(),
            seconds: 1_798_545_600,
            settings: BTreeMap::new(),
            door: Box::new(Inside(Rc::clone(&memory))),
        };
        Self { app, memory }
    }

    /// The time: `2026-12-29T12:00:00Z`, and in seconds since 1970.
    pub fn at(mut self, now: &str, seconds: u64) -> Self {
        self.app.now = now.to_string();
        self.app.seconds = seconds;
        self
    }

    pub fn setting(mut self, key: &str, value: &str) -> Self {
        self.app.settings.insert(key.to_string(), value.to_string());
        self
    }

    /// The answer to the next request that has none yet. Without one, there is no connection.
    pub fn answer(self, status: u16, body: &str) -> Self {
        self.memory.borrow_mut().answers.push(Answer {
            status,
            headers: BTreeMap::new(),
            body: body.to_string(),
        });
        self
    }

    /// Everything the plugin sent, the first one first.
    pub fn sent(&self) -> Vec<Sent> {
        self.memory.borrow().sent.clone()
    }
}

impl Door for Inside {
    fn ask(&self, mut question: Value) -> Result<Value, String> {
        let mut memory = self.0.borrow_mut();
        let name = question["name"].as_str().unwrap_or_default().to_string();
        Ok(match question["do"].as_str().unwrap_or_default() {
            "get" => memory.kept.get(&name).cloned().unwrap_or_default(),
            "set" => {
                match question["value"].take() {
                    Value::Null => memory.kept.remove(&name),
                    value => memory.kept.insert(name, value),
                };
                Value::Null
            }
            "add" => {
                let before = match memory.kept.get(&name) {
                    None => 0.0,
                    Some(kept) => kept.as_f64().ok_or("this is not a number")?,
                };
                let now = json!(before + question["by"].as_f64().unwrap_or_default());
                memory.kept.insert(name, now.clone());
                now
            }
            "names" => {
                let start = question["start"].as_str().unwrap_or_default();
                let names = memory.kept.keys().filter(|name| name.starts_with(start));
                json!(names.collect::<Vec<_>>())
            }
            "random" => json!("0123456789abcdef".repeat(4)),
            "emit" => {
                memory.sent.push(Sent::Event(name, question["data"].take()));
                Value::Null
            }
            "fetch" => {
                if let Some(question) = question.as_object_mut() {
                    question.remove("do");
                }
                memory.sent.push(Sent::Fetch(question));
                if memory.answers.is_empty() {
                    return Err("no connection".to_string());
                }
                let answer = memory.answers.remove(0);
                json!({ "status": answer.status, "headers": {}, "body": answer.body })
            }
            _ => Value::Null,
        })
    }
}
