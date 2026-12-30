#![doc = include_str!("../README.md")]

mod memory;
#[cfg(feature = "redis")]
mod remote;
#[cfg(feature = "sessions")]
mod sessions;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use hive_core::{App, Component, HttpError};
use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(feature = "sessions")]
pub use sessions::CacheSessions;

/// Remembers values for a while, in memory or in Redis. A copy of it is the same one.
#[derive(Clone)]
pub struct Cache {
    place: Place,
    name: Arc<str>,
    /// Who is making which value now, so others can wait for it.
    making: Arc<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>>,
}

#[derive(Clone)]
enum Place {
    Memory(Arc<memory::Memory>),
    #[cfg(feature = "redis")]
    Redis(Arc<remote::Remote>),
    /// The address can't be used; told when the app starts.
    Nowhere(Arc<str>),
}

/// Why the cache did not do it. Except for sessions, an app never notices.
#[derive(Debug, Clone)]
pub(crate) struct Failed(String);

impl From<Failed> for HttpError {
    fn from(failed: Failed) -> Self {
        HttpError::internal(format!("cache: {}", failed.0))
    }
}

/// The cache of this app, in a handler, job or other background work.
///
/// # Panics
/// Outside those, or when the app has no `Cache`.
pub fn cache() -> Cache {
    Cache::clone(&hive_core::state::<Cache>())
}

impl Cache {
    /// In the Redis of the environment variable `REDIS_URL`, or in memory when that is not set.
    pub fn from_env() -> Self {
        let url = std::env::var("REDIS_URL").unwrap_or_default();
        match url.trim().is_empty() {
            true => Self::memory(),
            false => Self::redis(url.trim()),
        }
    }

    /// In the memory of this server. It is empty after a restart.
    pub fn memory() -> Self {
        Self::at(Place::Memory(Arc::default()))
    }

    /// In Redis at this address: `redis://host:6379`, `rediss://user:password@host` or
    /// `redis://host/2` for its second database.
    pub fn redis(url: &str) -> Self {
        #[cfg(feature = "redis")]
        let place = match remote::Remote::new(url) {
            Ok(remote) => Place::Redis(Arc::new(remote)),
            Err(Failed(why)) => Place::Nowhere(why.into()),
        };
        #[cfg(not(feature = "redis"))]
        let place = {
            let _ = url;
            Place::Nowhere("REDIS_URL is set: switch on the feature `redis` of hive".into())
        };
        Self::at(place)
    }

    fn at(place: Place) -> Self {
        Self {
            place,
            name: "".into(),
            making: Arc::default(),
        }
    }

    /// Put a name before every key, for when several apps share one Redis.
    pub fn named(mut self, name: &str) -> Self {
        self.name = format!("{name}:").into();
        self
    }

    /// What is remembered under this name, if it still is.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let found = self.read(key).await.unwrap_or_else(|why| told(&why))?;
        // Remembered by another version of the app, which had another type.
        serde_json::from_str(&found).ok()
    }

    /// Remember this for so long.
    pub async fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T, keep: Duration) {
        match serde_json::to_string(value) {
            Ok(text) => {
                let done = self.write(key, text, Some(keep)).await;
                done.unwrap_or_else(|why| told(&why).unwrap_or_default());
            }
            Err(why) => tracing::warn!("cache: `{key}` can't be remembered: {why}"),
        }
    }

    /// What is remembered, or else what `make` gives, which is then remembered for so long. An error is
    /// not remembered. When many ask for it at once on this server, one of them makes it.
    pub async fn get_or<T, F, Fut>(
        &self,
        key: &str,
        keep: Duration,
        make: F,
    ) -> Result<T, HttpError>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, HttpError>>,
    {
        if let Some(found) = self.get(key).await {
            return Ok(found);
        }
        let turn = self.turn(key);
        let _turn = turn.lock().await;
        if let Some(found) = self.get(key).await {
            return Ok(found);
        }
        let made = make().await?;
        self.set(key, &made, keep).await;
        Ok(made)
    }

    fn turn(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(turn) = making.get(key).and_then(Weak::upgrade) {
            return turn;
        }
        making.retain(|_, turn| turn.strong_count() > 0);
        let turn = Arc::default();
        making.insert(key.to_string(), Arc::downgrade(&turn));
        turn
    }

    /// Forget one thing, after it changed.
    pub async fn forget(&self, key: &str) {
        let key = self.key(key);
        let done = match &self.place {
            Place::Memory(memory) => {
                memory.forget(&key);
                Ok(())
            }
            #[cfg(feature = "redis")]
            Place::Redis(remote) => remote.forget(&key).await,
            Place::Nowhere(why) => Err(Failed(why.to_string())),
        };
        done.unwrap_or_else(|why| told(&why).unwrap_or_default());
    }

    /// Forget everything of which the name starts with this: `forget_all("products:")`.
    pub async fn forget_all(&self, start: &str) {
        let start = self.key(start);
        let done = match &self.place {
            Place::Memory(memory) => {
                memory.forget_all(&start);
                Ok(())
            }
            #[cfg(feature = "redis")]
            Place::Redis(remote) => remote.forget_all(&start).await,
            Place::Nowhere(why) => Err(Failed(why.to_string())),
        };
        done.unwrap_or_else(|why| told(&why).unwrap_or_default());
    }

    /// A place for sessions that every server with this Redis knows:
    /// `SessionConfig::default().store(cache.sessions())`.
    #[cfg(feature = "sessions")]
    pub fn sessions(&self) -> CacheSessions {
        CacheSessions(self.clone())
    }

    fn key(&self, key: &str) -> String {
        format!("{}{key}", self.name)
    }

    async fn read(&self, key: &str) -> Result<Option<String>, Failed> {
        let key = self.key(key);
        match &self.place {
            Place::Memory(memory) => Ok(memory.get(&key)),
            #[cfg(feature = "redis")]
            Place::Redis(remote) => remote.get(&key).await,
            Place::Nowhere(why) => Err(Failed(why.to_string())),
        }
    }

    async fn write(&self, key: &str, value: String, keep: Option<Duration>) -> Result<(), Failed> {
        let key = self.key(key);
        match &self.place {
            Place::Memory(memory) => {
                memory.set(key, value, keep);
                Ok(())
            }
            #[cfg(feature = "redis")]
            Place::Redis(remote) => remote.set(&key, value, keep).await,
            Place::Nowhere(why) => Err(Failed(why.to_string())),
        }
    }
}

/// The app goes on as if nothing was remembered.
fn told<T>(why: &Failed) -> Option<T> {
    tracing::debug!("cache: {}", why.0);
    None
}

impl Component for Cache {
    fn register(self, app: App) -> App {
        let cache = self.clone();
        app.state(self).on_start(move |_| {
            let cache = cache.clone();
            async move {
                match &cache.place {
                    Place::Memory(_) => {}
                    #[cfg(feature = "redis")]
                    Place::Redis(remote) => match remote.ping().await {
                        Ok(()) => tracing::info!("cache: Redis answers"),
                        Err(Failed(why)) => {
                            tracing::warn!("cache: going on without Redis: {why}");
                        }
                    },
                    // A mistake in the settings is not something to go on with.
                    Place::Nowhere(why) => {
                        return Err(HttpError::internal(format!("cache: {why}")));
                    }
                }
                Ok(())
            }
        })
    }
}
