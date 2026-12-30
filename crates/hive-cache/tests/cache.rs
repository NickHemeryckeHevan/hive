//! In memory and, with HIVE_TEST_REDIS, in Redis.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hive::SessionStore;
use hive::prelude::*;

const HOUR: Duration = Duration::from_secs(3600);

fn places() -> Vec<Cache> {
    let mut all = vec![Cache::memory()];
    if let Ok(url) = std::env::var("HIVE_TEST_REDIS") {
        all.push(Cache::redis(&url));
    }
    let name = uuid::Uuid::new_v4().to_string();
    all.into_iter().map(|cache| cache.named(&name)).collect()
}

#[tokio::test]
async fn it_remembers_and_forgets() {
    for cache in places() {
        assert_eq!(cache.get::<String>("a").await, None);
        cache.set("a", "fern", HOUR).await;
        cache.set("plant:1", &1, HOUR).await;
        cache.set("plant:2", &vec![2, 3], HOUR).await;
        assert_eq!(cache.get::<String>("a").await.as_deref(), Some("fern"));
        assert_eq!(cache.get::<Vec<i64>>("plant:2").await, Some(vec![2, 3]));
        assert_eq!(cache.get::<i64>("a").await, None, "another type");
        cache.forget_all("plant:").await;
        assert_eq!(cache.get::<i64>("plant:1").await, None);
        assert!(cache.get::<String>("a").await.is_some());
        // Signs that mean something in a pattern don't here.
        cache.forget_all("*").await;
        cache.forget_all("[a]").await;
        assert!(cache.get::<String>("a").await.is_some());
        cache.forget("a").await;
        assert_eq!(cache.get::<String>("a").await, None);
        cache.set("short", "x", Duration::from_millis(60)).await;
        assert!(cache.get::<String>("short").await.is_some());
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(cache.get::<String>("short").await.is_none());
        cache.set("never", "x", Duration::ZERO).await;
        assert!(cache.get::<String>("never").await.is_none());
    }
}

#[tokio::test]
async fn one_makes_it_for_all() {
    for cache in places() {
        let made = AtomicUsize::new(0);
        let ask = || {
            cache.get_or("slow", HOUR, || async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(made.fetch_add(1, Ordering::SeqCst))
            })
        };
        let all = tokio::join!(ask(), ask(), ask());
        assert_eq!((all.0.unwrap(), all.1.unwrap(), all.2.unwrap()), (0, 0, 0));
        assert_eq!(made.load(Ordering::SeqCst), 1);
        // A mistake is not remembered.
        let wrong = cache.get_or::<i64, _, _>("wrong", HOUR, || async { Err(abort(503, "no")) });
        assert!(wrong.await.is_err());
        let right = cache.get_or("wrong", HOUR, || async { Ok(5) }).await;
        assert_eq!(right.unwrap(), 5);
    }
}

#[tokio::test]
async fn sessions() {
    for cache in places() {
        let (one, other) = (cache.sessions(), cache.sessions());
        let data = hive::SessionData::from([("user".to_string(), json!("robin"))]);
        assert!(one.load("1").await.unwrap().is_none());
        one.save("1", &data, Some(HOUR)).await.unwrap();
        assert_eq!(other.load("1").await.unwrap(), Some(data));
        other.delete("1").await.unwrap();
        assert!(one.load("1").await.unwrap().is_none());
    }
}

#[tokio::test]
async fn without_redis_the_app_goes_on() {
    let cache = Cache::redis("redis://127.0.0.1:1");
    let start = std::time::Instant::now();
    for n in 0..200 {
        let made = cache.get_or("a", HOUR, || async { Ok(n) }).await;
        assert_eq!(made.unwrap(), n);
    }
    assert!(start.elapsed() < Duration::from_secs(4), "it waits once");
    assert!(
        cache.sessions().load("1").await.is_err(),
        "nobody is logged out"
    );
    // A mistake in the address, on the other hand, is told without the password in it.
    let app = App::new().with(Cache::redis("http://user:secret@host"));
    let failed = app.run("127.0.0.1:0").await.unwrap_err().to_string();
    assert!(
        failed.contains("the address is not like") && !failed.contains("secret"),
        "{failed}"
    );
}

#[get("/count")]
async fn count() -> Reply {
    let n: i64 = cache().get::<i64>("n").await.unwrap_or_default() + 1;
    cache().set("n", &n, HOUR).await;
    Ok(n.to_string().into_response())
}

#[tokio::test]
async fn in_an_app() {
    for cache in places() {
        let c = TestClient::from_app(App::new().with(cache));
        c.get("/count").send().await.assert_status(200);
        assert_eq!(c.get("/count").send().await.text(), "2");
    }
}
