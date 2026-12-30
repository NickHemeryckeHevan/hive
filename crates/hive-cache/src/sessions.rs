//! Sessions in the cache.

use std::time::Duration;

use hive_core::{BoxFuture, HttpError};
use hive_session::{SessionData, SessionStore};

use crate::Cache;

/// See [`Cache::sessions`]. Unlike with other values, a problem with Redis is an error here: going on
/// would log everyone out.
pub struct CacheSessions(pub(crate) Cache);

fn key(id: &str) -> String {
    format!("session:{id}")
}

impl SessionStore for CacheSessions {
    fn load<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionData>, HttpError>> {
        Box::pin(async move {
            let found = self.0.read(&key(id)).await?;
            Ok(found.and_then(|text| serde_json::from_str(&text).ok()))
        })
    }

    fn save<'a>(
        &'a self,
        id: &'a str,
        data: &'a SessionData,
        keep: Option<Duration>,
    ) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move {
            let text = serde_json::to_string(data)?;
            Ok(self.0.write(&key(id), text, keep).await?)
        })
    }

    fn delete<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), HttpError>> {
        Box::pin(async move {
            self.0.forget(&key(id)).await;
            Ok(())
        })
    }
}
