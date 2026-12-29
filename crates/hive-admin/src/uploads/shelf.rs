//! What an uploaded plugin keeps: names with a JSON value, in a file of its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use hive_core::HttpError;
use serde_json::Value;

use crate::plugin_store::JsonFile;

/// Names and values together, in bytes.
const MOST_BYTES: usize = 1024 * 1024;
const MOST_THINGS: usize = 5000;
const LONGEST_NAME: usize = 200;

pub(crate) struct Shelf {
    path: PathBuf,
    all: Mutex<Things>,
    /// The plugin was removed; what still runs must not bring the file back.
    removed: AtomicBool,
    /// One at a time, so an older state never replaces a newer one.
    saving: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Things {
    by_name: BTreeMap<String, Value>,
    bytes: usize,
    changed: bool,
}

impl Shelf {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let by_name: BTreeMap<String, Value> = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .map_err(|_| format!("what it kept in {} can't be read", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(format!("can't read {}: {e}", path.display())),
        };
        let bytes = by_name.iter().map(|(name, value)| size(name, value)).sum();
        let all = Things {
            by_name,
            bytes,
            changed: false,
        };
        Ok(Self {
            path,
            all: Mutex::new(all),
            removed: AtomicBool::new(false),
            saving: tokio::sync::Mutex::default(),
        })
    }

    fn all(&self) -> MutexGuard<'_, Things> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, name: &str) -> Value {
        self.all().by_name.get(name).cloned().unwrap_or_default()
    }

    pub fn set(&self, name: &str, value: Value) -> Result<(), String> {
        self.all().set(name, value)
    }

    /// Count something: other calls that do the same at that moment are not lost.
    pub fn add(&self, name: &str, by: f64) -> Result<Value, String> {
        let mut all = self.all();
        let now = match all.by_name.get(name) {
            None => 0.0,
            Some(value) => value.as_f64().ok_or("that is not a number")?,
        };
        let sum = now + by;
        let whole = sum.fract() == 0.0 && sum.abs() < 9e15;
        let value = match whole {
            true => Value::from(sum as i64),
            false => Value::from(sum),
        };
        all.set(name, value.clone())?;
        Ok(value)
    }

    pub fn names(&self, start: &str) -> Vec<String> {
        let all = self.all();
        let from = all.by_name.range(start.to_string()..);
        from.map(|(name, _)| name)
            .take_while(|name| name.starts_with(start))
            .cloned()
            .collect()
    }

    /// Everything with this email address in it, whatever the plugin says about it.
    pub fn about(&self, email: &str) -> Vec<(String, Value)> {
        let all = self.all();
        let found = all.by_name.iter().filter(|(k, v)| is_about(k, v, email));
        found.map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn erase(&self, email: &str) -> usize {
        let names = self.about(email).into_iter().map(|(name, _)| name);
        let mut all = self.all();
        let erased = names.filter(|name| all.set(name, Value::Null).is_ok());
        erased.count()
    }

    pub async fn remove(&self) -> Result<(), HttpError> {
        let _one_at_a_time = self.saving.lock().await;
        self.removed.store(true, Ordering::Release);
        remove(&self.path)
    }

    /// Write the file if something changed.
    pub async fn save(&self) -> Result<(), HttpError> {
        let _one_at_a_time = self.saving.lock().await;
        if self.removed.load(Ordering::Acquire) {
            return Ok(());
        }
        let text = {
            let mut all = self.all();
            if !all.changed {
                return Ok(());
            }
            all.changed = false;
            serde_json::to_vec(&all.by_name)?
        };
        let path = self.path.clone();
        let written = tokio::task::spawn_blocking(move || JsonFile::write(&path, &text)).await?;
        written.map_err(|e| {
            self.all().changed = true;
            HttpError::internal(format!("can't write {}: {e}", self.path.display()))
        })
    }
}

/// Delete the file of a plugin, if there is one.
pub(crate) fn remove(path: &Path) -> Result<(), HttpError> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(HttpError::internal(format!(
            "can't delete {}: {e}",
            path.display()
        ))),
        _ => Ok(()),
    }
}

impl Things {
    /// `null` takes it away.
    fn set(&mut self, name: &str, value: Value) -> Result<(), String> {
        let old = self.by_name.get(name).map_or(0, |old| size(name, old));
        if value.is_null() {
            self.changed |= self.by_name.remove(name).is_some();
            self.bytes -= old;
            return Ok(());
        }
        if name.is_empty() || name.len() > LONGEST_NAME {
            return Err(format!("a name has 1 to {LONGEST_NAME} characters"));
        }
        let bytes = self.bytes - old + size(name, &value);
        if bytes > MOST_BYTES || (old == 0 && self.by_name.len() >= MOST_THINGS) {
            return Err("it keeps too much already".to_string());
        }
        self.by_name.insert(name.to_string(), value);
        self.bytes = bytes;
        self.changed = true;
        Ok(())
    }
}

fn size(name: &str, value: &Value) -> usize {
    name.len() + value.to_string().len()
}

fn is_about(name: &str, value: &Value, email: &str) -> bool {
    let email = email.to_lowercase();
    let has = |text: &str| {
        let text = text.to_lowercase();
        // As a whole address: `ada@example.com` is not `nevada@example.com`.
        text.match_indices(&email).any(|(at, _)| {
            let part = |c: char| c.is_alphanumeric() || "._%+-@".contains(c);
            let before = text[..at].chars().next_back();
            let mut after = text[at + email.len()..].chars();
            let ends = match after.next() {
                // The dot at the end of a sentence.
                Some('.') => !after.next().is_some_and(char::is_alphanumeric),
                Some(c) => !part(c),
                None => true,
            };
            !before.is_some_and(part) && ends
        })
    };
    fn any(value: &Value, has: &dyn Fn(&str) -> bool) -> bool {
        match value {
            Value::String(text) => has(text),
            Value::Array(all) => all.iter().any(|v| any(v, has)),
            Value::Object(all) => all.iter().any(|(k, v)| has(k) || any(v, has)),
            _ => false,
        }
    }
    has(name) || any(value, &has)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn empty() -> Shelf {
        Shelf::open(PathBuf::from("/nonexistent/x.json")).unwrap()
    }

    #[test]
    fn things_and_their_limits() {
        let shelf = empty();
        shelf.set("a:1", json!({ "x": 1 })).unwrap();
        shelf.set("a:2", json!("two")).unwrap();
        shelf.set("b", json!(3)).unwrap();
        assert_eq!(shelf.names("a:"), ["a:1", "a:2"]);
        assert_eq!((shelf.get("b"), shelf.get("c")), (json!(3), Value::Null));
        assert_eq!(shelf.add("b", 2.0), Ok(json!(5)));
        assert_eq!(shelf.add("new", 0.5), Ok(json!(0.5)));
        assert!(shelf.add("a:2", 1.0).is_err());
        shelf.set("a:1", Value::Null).unwrap();
        assert_eq!(shelf.names("a:"), ["a:2"]);

        let big = json!("x".repeat(MOST_BYTES / 2));
        shelf.set("big", big.clone()).unwrap();
        assert!(shelf.set("big too", big.clone()).is_err());
        shelf.set("big", big.clone()).unwrap();
        shelf.set("big", Value::Null).unwrap();
        shelf.set("big too", big).unwrap();
        assert!(shelf.set("", json!(1)).is_err());
        assert!(shelf.set(&"n".repeat(201), json!(1)).is_err());
    }

    #[test]
    fn what_is_about_a_person() {
        let shelf = empty();
        shelf.set("ada@example.com", json!(1)).unwrap();
        shelf
            .set("order", json!({ "by": ["Ada <Ada@Example.com>"] }))
            .unwrap();
        shelf
            .set("note", json!("Mail ada@example.com. Then wait"))
            .unwrap();
        shelf
            .set("other", json!("nevada@example.com ada@example.com.au"))
            .unwrap();
        let names: Vec<String> = shelf
            .about("ada@example.com")
            .into_iter()
            .map(|f| f.0)
            .collect();
        assert_eq!(names, ["ada@example.com", "note", "order"]);
        assert_eq!(shelf.erase("ADA@example.com"), 3);
        assert_eq!(shelf.names(""), ["other"]);
    }
}
