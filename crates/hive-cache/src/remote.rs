//! Values in Redis, also in Valkey and others that speak the same.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{Client, FromRedisValue, cmd};
use tokio::sync::OnceCell;

use crate::Failed;

/// How long one question may take. A cache that is slower than this doesn't help.
const PATIENCE: Duration = Duration::from_millis(1000);
/// After no answer it isn't asked for a while, or every page would wait for it.
const REST: Duration = Duration::from_secs(5);

pub(crate) struct Remote {
    client: Client,
    connection: OnceCell<ConnectionManager>,
    born: Instant,
    /// Milliseconds after `born` until which it rests.
    rests: AtomicU64,
}

impl Remote {
    pub fn new(url: &str) -> Result<Self, Failed> {
        // Not the error of the parser: it can repeat the password.
        let wrong = "the address is not like redis://host:6379 or rediss://user:password@host";
        let client = Client::open(url).map_err(|_| Failed(wrong.to_string()))?;
        Ok(Self {
            client,
            connection: OnceCell::new(),
            born: Instant::now(),
            rests: AtomicU64::new(0),
        })
    }

    async fn connection(&self) -> Result<ConnectionManager, redis::RedisError> {
        let connect = || {
            let config = ConnectionManagerConfig::new()
                .set_number_of_retries(1)
                .set_connection_timeout(Some(PATIENCE))
                .set_response_timeout(Some(PATIENCE));
            ConnectionManager::new_with_config(self.client.clone(), config)
        };
        self.connection.get_or_try_init(connect).await.cloned()
    }

    async fn ask<T: FromRedisValue>(&self, question: &redis::Cmd) -> Result<T, Failed> {
        let now = self.born.elapsed().as_millis() as u64;
        if now < self.rests.load(Ordering::Relaxed) {
            return Err(Failed("Redis did not answer a moment ago".to_string()));
        }
        let ask = async { question.query_async(&mut self.connection().await?).await };
        let why = match tokio::time::timeout(PATIENCE * 2, ask).await {
            Ok(Ok(answer)) => return Ok(answer),
            // It answered, and only this question was wrong.
            Ok(Err(e)) if !(e.is_io_error() || e.is_timeout() || e.is_connection_dropped()) => {
                tracing::warn!("cache: Redis says: {e}");
                return Err(Failed(e.to_string()));
            }
            Ok(Err(e)) => e.to_string(),
            Err(_) => "it takes too long".to_string(),
        };
        let until = now + REST.as_millis() as u64;
        if self.rests.swap(until, Ordering::Relaxed) <= now {
            tracing::warn!("cache: Redis doesn't answer, going on without it: {why}");
        }
        Err(Failed(why))
    }

    pub async fn ping(&self) -> Result<(), Failed> {
        self.ask::<String>(&cmd("PING")).await.map(drop)
    }

    pub async fn get(&self, key: &str) -> Result<Option<String>, Failed> {
        self.ask(cmd("GET").arg(key)).await
    }

    pub async fn set(
        &self,
        key: &str,
        value: String,
        keep: Option<Duration>,
    ) -> Result<(), Failed> {
        let mut set = cmd("SET");
        set.arg(key).arg(value);
        if let Some(keep) = keep {
            let keep = keep.as_millis().min(i64::MAX as u128 / 4) as u64;
            if keep == 0 {
                return self.forget(key).await;
            }
            set.arg("PX").arg(keep);
        }
        self.ask(&set).await
    }

    pub async fn forget(&self, key: &str) -> Result<(), Failed> {
        self.ask(cmd("DEL").arg(key)).await
    }

    pub async fn forget_all(&self, start: &str) -> Result<(), Failed> {
        let mut pattern = String::new();
        for c in start.chars() {
            if "*?[]^-\\".contains(c) {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        pattern.push('*');
        let mut at = "0".to_string();
        loop {
            // Bit by bit: Redis does one thing at a time, and others are waiting.
            let mut scan = cmd("SCAN");
            scan.arg(&at)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(1000);
            let (next, keys): (String, Vec<String>) = self.ask(&scan).await?;
            if !keys.is_empty() {
                self.ask::<()>(cmd("UNLINK").arg(&keys)).await?;
            }
            if next == "0" {
                return Ok(());
            }
            at = next;
        }
    }
}
