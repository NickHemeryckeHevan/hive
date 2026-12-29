//! Jobs on SQLite and, with HIVE_TEST_POSTGRES, on Postgres.

use std::sync::Mutex;
use std::time::Duration;

use hive::prelude::*;

/// What ran, in this test program. Each test uses its own words.
static RAN: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(what: impl Into<String>) {
    RAN.lock().unwrap().push(what.into());
}

fn times(what: &str) -> usize {
    RAN.lock().unwrap().iter().filter(|w| *w == what).count()
}

async fn until(what: &str, count: usize) {
    for _ in 0..200 {
        if times(what) >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("`{what}` ran {} times, not {count}", times(what));
}

#[job]
async fn greet(name: String, times: u32) -> Reply<()> {
    // State and the database are there, as in a handler.
    let one: i64 = db().value("SELECT CAST(1 AS BIGINT)", params![]).await?;
    note(format!("greet {name} {}", i64::from(times) * one));
}

#[job(tries = 1)]
async fn explode(name: String) {
    note(format!("explode {name}"));
    panic!("boom");
}

#[job]
async fn stumble(name: String) -> Result<(), std::io::Error> {
    note(format!("stumble {name}"));
    Err(std::io::Error::other("not today"))
}

#[job]
async fn slow(name: String) {
    tokio::time::sleep(Duration::from_millis(400)).await;
    note(format!("slow {name}"));
}

#[every("1s")]
async fn tick() {
    let place = state::<String>();
    note(format!("tick {place}"));
}

#[post("/greet/<name>")]
async fn ask(name: String) -> Reply<StatusCode> {
    greet::queue(name, 2).await?;
    StatusCode::ACCEPTED
}

struct Place {
    url: String,
    name: String,
}

async fn places() -> Vec<Place> {
    let name = format!("hive_{}", uuid::Uuid::new_v4().simple());
    let file = std::env::temp_dir().join(format!("{name}.db"));
    let mut out = vec![Place {
        url: format!("sqlite:{}", file.display()),
        name: name.clone(),
    }];
    if let Ok(admin) = std::env::var("HIVE_TEST_POSTGRES") {
        let make = format!("CREATE DATABASE {name}");
        Db::open(&admin).run(&make, params![]).await.unwrap();
        out.push(Place {
            url: format!("{}/{name}", admin.rsplit_once('/').unwrap().0),
            name: format!("{name}_pg"),
        });
    }
    out
}

fn app(place: &Place) -> CompiledApp {
    let app = App::new()
        .state(place.name.clone())
        .with(Db::open(&place.url))
        .with(Jobs::new());
    app.build().unwrap()
}

#[tokio::test]
async fn queue_and_retry() {
    for place in places().await {
        let app = app(&place);
        let db = app.state::<Db>().unwrap();
        let server = TestServer::start(app.clone()).await;
        let name = &place.name;

        let client = TestClient::new(app.clone());
        client
            .post(format!("/greet/{name}"))
            .send()
            .await
            .assert_status(202);
        until(&format!("greet {name} 2"), 1).await;

        app.scope(async {
            explode::queue(name.clone()).await.unwrap();
            stumble::queue(name.clone()).await.unwrap();
            greet::later(Duration::from_millis(700), "later".into(), 1)
                .await
                .unwrap();
        })
        .await;
        until(&format!("explode {name}"), 1).await;
        until(&format!("stumble {name}"), 1).await;
        let waited = times("greet later 1");
        until("greet later 1", waited + 1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;

        let sql = "SELECT name, state, error FROM hive_jobs ORDER BY name";
        let left: Vec<(String, String, String)> = db.all(sql, params![]).await.unwrap();
        assert_eq!(left.len(), 2, "{left:?}: what went well is gone");
        assert_eq!(
            (left[0].0.as_str(), left[0].1.as_str()),
            ("explode", "failed")
        );
        assert!(left[0].2.contains("boom"));
        assert_eq!(
            (left[1].0.as_str(), left[1].1.as_str()),
            ("stumble", "waiting")
        );
        assert!(left[1].2.contains("not today"));
        server.stop().await;
    }
}

#[tokio::test]
async fn only_with_the_transaction() {
    for place in places().await {
        let app = app(&place);
        let db = app.state::<Db>().unwrap();
        app.start().await.unwrap();
        let waiting = || async {
            db.value::<i64>("SELECT COUNT(*) FROM hive_jobs", params![])
                .await
                .unwrap()
        };

        let tx = db.begin().await.unwrap();
        greet::queue_in(&tx, "undone".into(), 1).await.unwrap();
        drop(tx);
        assert_eq!(waiting().await, 0);
        let tx = db.begin().await.unwrap();
        greet::queue_in(&tx, "kept".into(), 1).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(waiting().await, 1);
    }
}

#[tokio::test]
async fn several_servers_do_everything_once() {
    for place in places().await {
        let (a, b) = (app(&place), app(&place));
        a.start().await.unwrap();
        let names: Vec<String> = (0..40).map(|n| format!("{}-{n}", place.name)).collect();
        a.scope(async {
            for name in &names {
                greet::queue(name.clone(), 1).await.unwrap();
            }
        })
        .await;
        let servers = [TestServer::start(a).await, TestServer::start(b).await];
        for name in &names {
            until(&format!("greet {name} 1"), 1).await;
        }
        // Both have the clock running, only one does it each second.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        for server in servers {
            server.stop().await;
        }
        for name in &names {
            assert_eq!(times(&format!("greet {name} 1")), 1);
        }
        let ticks = times(&format!("tick {}", place.name));
        assert!((2..=5).contains(&ticks), "{ticks}");
    }
}

#[tokio::test]
async fn stops_when_done_and_takes_over() {
    for place in places().await {
        let app = app(&place);
        let db = app.state::<Db>().unwrap();
        app.start().await.unwrap();
        // Left behind by a server that died: its time is up.
        let sql = "INSERT INTO hive_jobs (id, name, args, run_at, tries, max_tries, state) \
                   VALUES ('x', 'greet', $1, 0, 1, 5, 'running')";
        let args = format!("[\"left {}\", 1]", place.name);
        db.run(sql, params![args]).await.unwrap();

        let server = TestServer::start(app.clone()).await;
        until(&format!("greet left {} 1", place.name), 1).await;

        app.scope(slow::queue(place.name.clone())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        server.stop().await; // waits for the job that runs
        assert_eq!(times(&format!("slow {}", place.name)), 1);
        let left: i64 = db
            .value("SELECT COUNT(*) FROM hive_jobs", params![])
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}

#[tokio::test]
async fn says_what_is_missing() {
    let error = App::new().with(Jobs::new()).build().unwrap().start().await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("Db::from_env()"), "{error}");

    let app = App::new().build().unwrap();
    assert!(app.notes().iter().any(|n| n.contains("Jobs::new()")));
}
