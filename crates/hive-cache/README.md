# hive-cache

Remember what takes long to make: in memory, or in Redis when several servers have to share it.

```toml
hive = { …, features = ["cache"] } # or "redis"
```

```rust
use std::time::Duration;

use hive::prelude::*;

#[get("/weather")]
async fn weather() -> Reply {
    let minutes = Duration::from_secs(10 * 60);
    let text: String = cache().get_or("weather", minutes, || async {
        // Something slow, which now happens once in ten minutes.
        Ok("Sunny".to_string())
    }).await?;
    Ok(text.into_response())
}

fn app() -> App {
    App::new().with(Cache::from_env())
}
# app();
```

`Cache::from_env()` uses the Redis in `REDIS_URL` (`redis://host:6379`, or `rediss://` for a safe connection), and memory when
that is not set. So on your own computer you need nothing.

| | |
| --- | --- |
| `cache().get_or(key, keep, make)` | what is remembered, or else make it and remember it. When many ask at once, one of them makes it |
| `cache().get(key)`, `.set(key, &value, keep)` | the same by hand |
| `cache().forget(key)`, `.forget_all("products:")` | after a change |
| `Cache::from_env().named("shop")` | when several apps share one Redis |
| `SessionConfig::default().store(cache.sessions())` | sessions that every server knows |

- Values are kept as JSON, so anything with serde works.
- **A cache may lose everything at any time.** Don't keep anything in it that exists nowhere else.
- When Redis doesn't answer, the app goes on without it: everything is made again, and the log says so. Only sessions can't do
  without it.
- In memory there is room for 10,000 things. When it is full, what would expire first goes first.
