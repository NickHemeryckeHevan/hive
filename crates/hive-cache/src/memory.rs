//! Values in the memory of this server.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const MOST: usize = 10_000;

#[derive(Default)]
pub(crate) struct Memory(Mutex<HashMap<String, Kept>>);

struct Kept {
    value: String,
    /// `None`: until it has to make room.
    until: Option<Instant>,
}

impl Memory {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Kept>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let mut all = self.all();
        let kept = all.get(key)?;
        if kept.until.is_some_and(|until| until <= Instant::now()) {
            all.remove(key);
            return None;
        }
        Some(kept.value.clone())
    }

    pub fn set(&self, key: String, value: String, keep: Option<Duration>) {
        let now = Instant::now();
        let mut all = self.all();
        if all.len() >= MOST && !all.contains_key(&key) {
            all.retain(|_, kept| kept.until.is_none_or(|until| until > now));
            if all.len() >= MOST {
                // Room for a while, as looking for what to throw away takes time.
                let mut ends: Vec<_> = all.values().filter_map(|kept| kept.until).collect();
                ends.sort_unstable();
                match ends.get(MOST / 10).or(ends.last()).copied() {
                    Some(end) => all.retain(|_, kept| kept.until.is_none_or(|until| until > end)),
                    None => all.clear(),
                }
            }
        }
        // So far away that it can't be counted is the same as always.
        let until = keep.and_then(|keep| now.checked_add(keep));
        all.insert(key, Kept { value, until });
    }

    pub fn forget(&self, key: &str) {
        self.all().remove(key);
    }

    pub fn forget_all(&self, start: &str) {
        self.all().retain(|key, _| !key.starts_with(start));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_stays_small() {
        let memory = Memory::default();
        for n in 0..MOST as u64 + 5 {
            let keep = Duration::from_secs(100 + n);
            memory.set(n.to_string(), "x".into(), Some(keep));
        }
        assert!(memory.all().len() <= MOST);
        assert!(memory.get("0").is_none(), "what expires first goes first");
        assert!(memory.get(&(MOST + 4).to_string()).is_some());
    }
}
