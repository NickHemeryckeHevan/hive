//! Keeping sessions on the server.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use hive_core::{BoxFuture, HttpError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::now_unix_secs;

pub type SessionData = HashMap<String, Value>;

/// Where server-side sessions are kept. Implement it to use a database.
///
/// Ids are random and made by Hive; an id a visitor sends is only used if `load` knows it.
pub trait SessionStore: Send + Sync + 'static {
    /// The data of a session, or `None` if it doesn't exist or has expired.
    fn load<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionData>, HttpError>>;

    /// Save a session, to be forgotten `keep` from now (`None`: never).
    fn save<'a>(
        &'a self,
        id: &'a str,
        data: &'a SessionData,
        keep: Option<Duration>,
    ) -> BoxFuture<'a, Result<(), HttpError>>;

    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>>;
}

const CLEAN_EVERY: Duration = Duration::from_secs(600);

/// Sessions in memory: fast, but a restart logs everyone out and several servers can't share it.
#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    sessions: HashMap<String, (Option<Instant>, SessionData)>,
    cleaned: Option<Instant>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn with<T>(&self, f: impl FnOnce(&mut Memory) -> T) -> T {
        f(&mut self.inner.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl SessionStore for MemoryStore {
    fn load<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionData>, HttpError>> {
        let now = Instant::now();
        let found = self.with(|m| match m.sessions.get(id) {
            Some((until, data)) if until.is_none_or(|t| t > now) => Some(data.clone()),
            _ => None,
        });
        Box::pin(async move { Ok(found) })
    }

    fn save<'a>(
        &'a self,
        id: &'a str,
        data: &'a SessionData,
        keep: Option<Duration>,
    ) -> BoxFuture<'a, Result<(), HttpError>> {
        let now = Instant::now();
        self.with(|m| {
            if m.cleaned.is_none_or(|t| now - t > CLEAN_EVERY) {
                m.sessions
                    .retain(|_, (until, _)| until.is_none_or(|t| t > now));
                m.cleaned = Some(now);
            }
            let until = keep.and_then(|k| now.checked_add(k));
            m.sessions.insert(id.to_string(), (until, data.clone()));
        });
        Box::pin(async { Ok(()) })
    }

    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>> {
        self.with(|m| m.sessions.remove(id));
        Box::pin(async { Ok(()) })
    }
}

/// Sessions as files in a folder of their own: they survive a restart.
pub struct FileStore {
    folder: PathBuf,
    cleaned: Mutex<Option<Instant>>,
}

#[derive(Serialize, Deserialize)]
struct SessionFile {
    /// Unix time in seconds.
    until: Option<u64>,
    data: SessionData,
}

impl FileStore {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            cleaned: Mutex::new(None),
        }
    }

    fn path(&self, id: &str) -> Result<PathBuf, HttpError> {
        let plain = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !plain {
            return Err(HttpError::internal("invalid session id"));
        }
        Ok(self.folder.join(format!("{id}.session")))
    }

    async fn read(path: &Path) -> Result<Option<SessionData>, HttpError> {
        let raw = match tokio::fs::read(path).await {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let file: SessionFile = serde_json::from_slice(&raw)?;
        let alive = file.until.is_none_or(|t| t > now_unix_secs());
        Ok(alive.then_some(file.data))
    }

    /// Remove expired files, at most once per [`CLEAN_EVERY`].
    async fn clean(&self) -> Result<(), HttpError> {
        {
            let mut cleaned = self.cleaned.lock().unwrap_or_else(PoisonError::into_inner);
            if cleaned.is_some_and(|t| t.elapsed() < CLEAN_EVERY) {
                return Ok(());
            }
            *cleaned = Some(Instant::now());
        }
        let mut entries = tokio::fs::read_dir(&self.folder).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "session")
                && matches!(Self::read(&path).await, Ok(None))
            {
                let _ = tokio::fs::remove_file(&path).await;
            }
        }
        Ok(())
    }
}

impl SessionStore for FileStore {
    fn load<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionData>, HttpError>> {
        Box::pin(async move { Self::read(&self.path(id)?).await })
    }

    fn save<'a>(
        &'a self,
        id: &'a str,
        data: &'a SessionData,
        keep: Option<Duration>,
    ) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move {
            let path = self.path(id)?;
            private_folder(&self.folder).await?;
            self.clean().await?;
            let raw = serde_json::to_vec(&SessionFile {
                until: keep.map(|k| now_unix_secs().saturating_add(k.as_secs())),
                data: data.clone(),
            })?;
            // Write next to it and rename, so nobody ever reads half a file.
            let temp = self.folder.join(format!("{}.tmp", uuid::Uuid::new_v4()));
            write_private(&temp, &raw).await?;
            tokio::fs::rename(&temp, &path).await?;
            Ok(())
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move {
            match tokio::fs::remove_file(self.path(id)?).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }
        })
    }
}

/// Make the folder, readable only by the user the app runs as.
async fn private_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(folder).await
}

async fn write_private(path: &Path, raw: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(raw).await?;
    file.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn works(store: impl SessionStore) {
        let data = SessionData::from([("user".to_string(), Value::from("robin"))]);
        let hour = Some(Duration::from_secs(3600));
        assert!(store.load("a-1").await.unwrap().is_none());
        store.save("a-1", &data, hour).await.unwrap();
        store.save("a-2", &data, None).await.unwrap();
        store
            .save("a-3", &data, Some(Duration::ZERO))
            .await
            .unwrap();
        assert_eq!(store.load("a-1").await.unwrap(), Some(data.clone()));
        assert_eq!(store.load("a-2").await.unwrap(), Some(data));
        assert!(store.load("a-3").await.unwrap().is_none(), "expired");
        store.delete("a-1").await.unwrap();
        store.delete("a-1").await.unwrap();
        assert!(store.load("a-1").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn memory_store() {
        works(MemoryStore::new()).await;
    }

    #[tokio::test]
    async fn file_store() {
        let folder = std::env::temp_dir().join(format!("hive_sessions_{}", uuid::Uuid::new_v4()));
        works(FileStore::new(&folder)).await;
        let store = FileStore::new(&folder);
        assert!(store.load("a-2").await.unwrap().is_some(), "survives");
        assert!(store.load("../a-2").await.is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
