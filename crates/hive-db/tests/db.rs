//! The same tests on SQLite and Postgres. Postgres only runs with HIVE_TEST_POSTGRES set to an
//! address where databases may be made: postgres://postgres:hive@127.0.0.1:55480/postgres

use std::collections::HashMap;

use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Open,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Task {
    id: i64,
    title: String,
    urgent: bool,
    state: State,
    price: Option<f64>,
    labels: Vec<String>,
}

#[derive(Serialize)]
struct NewTask {
    title: String,
    urgent: bool,
    state: State,
    labels: Vec<String>,
}

#[derive(Serialize, Default)]
struct Changes {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    price: Option<f64>,
}

struct Place {
    db: Db,
    url: String,
    folder: Option<std::path::PathBuf>,
}

/// A new empty database of each kind there is.
async fn places() -> Vec<Place> {
    let name = format!("hive_{}", uuid::Uuid::new_v4().simple());
    let folder = std::env::temp_dir().join(&name);
    let url = format!("sqlite:{}/new/app.db", folder.display());
    let mut out = vec![Place {
        db: Db::open(&url),
        url,
        folder: Some(folder),
    }];
    if let Ok(admin) = std::env::var("HIVE_TEST_POSTGRES") {
        let make = format!("CREATE DATABASE {name}");
        Db::open(&admin).run(&make, params![]).await.unwrap();
        let url = format!("{}/{name}", admin.rsplit_once('/').unwrap().0);
        out.push(Place {
            db: Db::open(&url),
            url,
            folder: None,
        });
    }
    out
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

async fn with_tasks(db: &Db) {
    let (id, json) = if db.is_postgres() {
        ("BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY", "JSONB")
    } else {
        ("INTEGER PRIMARY KEY", "JSON")
    };
    let sql = format!(
        "CREATE TABLE tasks (id {id}, title TEXT NOT NULL UNIQUE, urgent BOOLEAN NOT NULL, \
         state TEXT NOT NULL DEFAULT 'open', price DOUBLE PRECISION, labels {json} NOT NULL)"
    );
    db.run(&sql, params![]).await.unwrap();
}

fn new(title: &str) -> NewTask {
    NewTask {
        title: title.into(),
        urgent: true,
        state: State::Open,
        labels: vec!["a \"b\"".into(), "ç".into()],
    }
}

#[tokio::test]
async fn structs_in_and_out() {
    for place in places().await {
        let db = &place.db;
        with_tasks(db).await;

        let task: Task = db.insert("tasks", &new("Feed the bees")).await.unwrap();
        assert_eq!((task.id, task.price), (1, None));
        assert!(task.urgent && task.state == State::Open);
        assert_eq!(task.labels, ["a \"b\"", "ç"]);

        let changes = Changes {
            price: Some(12.5),
            ..Changes::default()
        };
        let changed: Option<Task> = db.update("tasks", 1, &changes).await.unwrap();
        let changed = changed.unwrap();
        assert_eq!(changed.price, Some(12.5));
        assert_eq!(changed.title, "Feed the bees", "left out, so left alone");
        let nobody: Option<Task> = db.update("tasks", 99, &changes).await.unwrap();
        assert!(nobody.is_none());
        let same: Option<Task> = db.update("tasks", 1, &Changes::default()).await.unwrap();
        assert_eq!(same.unwrap(), changed);

        // The numbers say which value goes where, and one may be used twice.
        let sql = "SELECT * FROM tasks WHERE title = $2 AND id = $1 AND title = $2";
        let found: Option<Task> = db.one(sql, params![1, "Feed the bees"]).await.unwrap();
        assert_eq!(found.as_ref(), Some(&changed));
        let none: Option<Task> = db
            .one(sql, params![1, "'; DROP TABLE tasks; --"])
            .await
            .unwrap();
        assert!(none.is_none());

        let by_urgent = "SELECT title FROM tasks WHERE urgent = $1";
        let titles: Vec<String> = db.all(by_urgent, params![true]).await.unwrap();
        assert_eq!(titles, ["Feed the bees"]);
        let pair: (i64, String) = db
            .value("SELECT id, title FROM tasks", params![])
            .await
            .unwrap();
        assert_eq!(pair, (1, "Feed the bees".to_string()));
        let sum: f64 = db
            .value("SELECT SUM(price) FROM tasks", params![])
            .await
            .unwrap();
        assert_eq!(sum, 12.5);
        let ids: i64 = db
            .value("SELECT SUM(id) FROM tasks", params![])
            .await
            .unwrap();
        assert_eq!(ids, 1);
        let empty = "SELECT MAX(price) FROM tasks WHERE id = 99";
        assert_eq!(
            db.value::<Option<f64>>(empty, params![]).await.unwrap(),
            None
        );
        let any: serde_json::Value = db
            .value("SELECT urgent, labels FROM tasks", params![])
            .await
            .unwrap();
        assert_eq!(any, json!({ "urgent": true, "labels": ["a \"b\"", "ç"] }));
    }
}

#[tokio::test]
async fn errors_you_can_act_on() {
    for place in places().await {
        let db = &place.db;
        with_tasks(db).await;
        db.insert::<Task>("tasks", &new("once")).await.unwrap();
        let twice = db.insert::<Task>("tasks", &new("once")).await.unwrap_err();
        assert!(twice.is_duplicate(), "{twice:?}");

        let missing = "INSERT INTO tasks (title) VALUES ($1)";
        let refused = db.run(missing, params!["x"]).await.unwrap_err();
        assert!(matches!(refused, DbError::Refused(_)), "{refused:?}");

        let typo = db.run("SELEC 1", params![]).await.unwrap_err().to_string();
        assert!(
            typo.contains("syntax") && typo.contains("SELEC 1"),
            "{typo}"
        );

        for values in [params![], params![1, 2]] {
            let sql = "SELECT id FROM tasks WHERE id = $1";
            let wrong = db.all::<i64>(sql, values).await.unwrap_err();
            assert!(wrong.to_string().contains("value"), "{wrong}");
        }

        #[derive(Debug, Deserialize)]
        struct Odd {
            #[allow(dead_code)]
            title: i64,
        }
        let odd = db.all::<Odd>("SELECT title FROM tasks", params![]).await;
        assert!(odd.unwrap_err().to_string().contains("column `title`"));

        // Names can't be sent as values, so they have to be plain.
        let evil: HashMap<&str, i64> = HashMap::from([("id) VALUES (1); --", 1)]);
        assert!(db.insert::<Task>("tasks", &evil).await.is_err());
        assert!(db.insert::<Task>("tasks; --", &new("x")).await.is_err());
    }
}

#[tokio::test]
async fn all_or_nothing() {
    for place in places().await {
        let db = &place.db;
        with_tasks(db).await;
        let count = || async {
            db.value::<i64>("SELECT COUNT(*) FROM tasks", params![])
                .await
                .unwrap()
        };

        let tx = db.begin().await.unwrap();
        tx.insert::<Task>("tasks", &new("one")).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(count().await, 1);

        let tx = db.begin().await.unwrap();
        tx.insert::<Task>("tasks", &new("two")).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(count().await, 1);

        // Left halfway, like after a `?`. Many times, to see that no connection gets lost.
        for n in 0..25 {
            let tx = db.begin().await.unwrap();
            tx.insert::<Task>("tasks", &new(&format!("gone {n}")))
                .await
                .unwrap();
            drop(tx);
        }
        assert_eq!(count().await, 1);
        // The same when the visitor leaves while a query runs.
        for n in 0..25 {
            let work = async {
                let tx = db.begin().await.unwrap();
                tx.insert::<Task>("tasks", &new(&format!("left {n}")))
                    .await
                    .unwrap();
                std::future::pending::<()>().await;
            };
            let _ = tokio::time::timeout(std::time::Duration::from_millis(5), work).await;
        }
        assert_eq!(count().await, 1);
    }
}

#[tokio::test]
async fn many_at_once() {
    for place in places().await {
        let db = &place.db;
        with_tasks(db).await;
        let all = (0..60).map(|n| {
            let db = db.clone();
            tokio::spawn(async move { db.insert::<Task>("tasks", &new(&n.to_string())).await })
        });
        for task in all.collect::<Vec<_>>() {
            task.await.unwrap().unwrap();
        }
        let count: i64 = db
            .value("SELECT COUNT(*) FROM tasks", params![])
            .await
            .unwrap();
        assert_eq!(count, 60);
    }
}

#[tokio::test]
async fn tables_are_made_once() {
    for place in places().await {
        // Two servers that start at the same moment, and later a third.
        let start = |url: String| async move {
            let db = Db::open(url).migrations(migrations!("tests/migrations"));
            db.migrate().await.map(|()| db)
        };
        let (a, b) = tokio::join!(start(place.url.clone()), start(place.url.clone()));
        let db = a.unwrap();
        b.unwrap();
        start(place.url.clone()).await.unwrap();
        let sql = "SELECT name FROM hive_migrations ORDER BY name";
        let ran: Vec<String> = db.all(sql, params![]).await.unwrap();
        assert_eq!(ran, ["001-people", "002-notes"]);
        let orphan = "INSERT INTO notes (id, person, text) VALUES (1, 99, 'x')";
        let refused = db.run(orphan, params![]).await.unwrap_err();
        assert!(matches!(refused, DbError::Refused(_)), "{refused:?}");

        // A file that changed after it ran is not ignored.
        let changed = Db::open(&place.url).migrations(hive_db::Migrations {
            files: &[("001-people", "CREATE TABLE people (id INTEGER)")],
            folder: "/nowhere",
        });
        let error = changed.migrate().await.unwrap_err().to_string();
        assert!(error.contains("001-people.sql was changed"), "{error}");

        // One that fails leaves nothing behind.
        let broken = Db::open(&place.url).migrations(hive_db::Migrations {
            files: &[("003-bad", "CREATE TABLE half (id INTEGER); SELEC 1;")],
            folder: "/nowhere",
        });
        let error = broken.migrate().await.unwrap_err().to_string();
        assert!(error.contains("003-bad.sql"), "{error}");
        assert!(
            db.all::<i64>("SELECT id FROM half", params![])
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn postgres_types() {
    for place in places().await {
        let db = &place.db;
        if !db.is_postgres() {
            continue;
        }
        let row: serde_json::Value = db
            .value(
                "SELECT 1234567.89::numeric AS money, -0.05::numeric AS small, 100000000::numeric AS round, \
                 0.00001234::numeric AS tiny, 0::numeric AS nil, \
                 '2027-01-02 03:04:05+01'::timestamptz AS at, '2027-01-02'::date AS day, '03:04'::time AS clock, \
                 ARRAY[1, 2, NULL]::int[] AS list, 'a0000000-0000-4000-8000-000000000001'::uuid AS id, \
                 1.1::real AS real, NULL::int AS nothing, '{\"a\": 1}'::jsonb AS data",
                params![],
            )
            .await
            .unwrap();
        assert_eq!(
            row,
            json!({
                "money": 1234567.89, "small": -0.05, "round": 100000000, "tiny": 0.00001234, "nil": 0,
                "at": "2027-01-02T02:04:05Z", "day": "2027-01-02", "clock": "03:04:00",
                "list": [1, 2, null], "id": "a0000000-0000-4000-8000-000000000001",
                "real": 1.1, "nothing": null, "data": { "a": 1 },
            })
        );
        db.run("CREATE TYPE mood AS ENUM ('good', 'bad')", params![])
            .await
            .unwrap();
        db.run(
            "CREATE TABLE odd (at TIMESTAMPTZ, day DATE, money NUMERIC, mood MOOD, raw BYTEA, data JSONB)",
            params![],
        )
        .await
        .unwrap();
        // All sent as plain text; Postgres reads them as the type of the column.
        let sql = "INSERT INTO odd VALUES ($1, $2, $3, $4, $5, $6)";
        let values = params![
            "2027-01-02T03:04:05Z",
            "2027-01-02",
            9.95,
            "good",
            vec![0u8, 255],
            "text"
        ];
        db.run(sql, values).await.unwrap();
        let back = "SELECT money, mood, raw, data FROM odd";
        let back: (f64, String, Vec<u8>, String) = db.value(back, params![]).await.unwrap();
        assert_eq!(back, (9.95, "good".into(), vec![0, 255], "text".into()));

        let some = "SELECT x FROM generate_series(1, 5) x WHERE x = ANY($1::int[])";
        let some: Vec<i64> = db.all(some, params![vec![2i64, 4]]).await.unwrap();
        assert_eq!(some, [2, 4]);

        // A column that appears while the query is already known to the connection.
        let one = Db::open(&place.url).max_connections(1);
        let sql = "SELECT * FROM odd";
        one.all::<serde_json::Value>(sql, params![]).await.unwrap();
        one.run("ALTER TABLE odd ADD COLUMN extra INT DEFAULT 7", params![])
            .await
            .unwrap();
        let rows: Vec<serde_json::Value> = one.all(sql, params![]).await.unwrap();
        assert_eq!(rows[0]["extra"], 7);
    }
}

#[tokio::test]
async fn an_address_that_makes_no_sense() {
    for (url, says) in [
        ("mysql://root:geheim@localhost/x", "must start with"),
        ("postgres://user:geheim@:x:/y", "not like postgres"),
        ("sqlite:", "needs a file name"),
    ] {
        let app = App::new()
            .manual_routes()
            .with(Db::open(url))
            .build()
            .unwrap();
        let error = app.start().await.unwrap_err().to_string();
        assert!(error.contains(says) && !error.contains("geheim"), "{error}");
    }
}

/// What a person types in a tool can read and never change anything, whatever they try.
#[tokio::test]
async fn looking_changes_nothing() {
    let limit = std::time::Duration::from_secs(1);
    for place in places().await {
        let db = &place.db;
        db.run("CREATE TABLE ferns (name TEXT, size BIGINT)", params![])
            .await
            .unwrap();
        for (name, size) in [("tree", Some(9)), ("wall", None), ("lady; DROP", Some(3))] {
            let sql = "INSERT INTO ferns VALUES ($1, $2)";
            db.run(sql, params![name, size]).await.unwrap();
        }
        let seen = db
            .look("SELECT name, size FROM ferns ORDER BY name; ", 2, limit)
            .await
            .unwrap();
        assert_eq!(seen.columns, ["name", "size"]);
        let text = |text: &str| Some(text.to_string());
        assert_eq!(
            seen.rows,
            [[text("lady; DROP"), text("3")], [text("tree"), text("9")]]
        );
        assert!(seen.more);
        let none = db
            .look("SELECT * FROM ferns WHERE 1 = 0", 9, limit)
            .await
            .unwrap();
        assert_eq!(
            (none.columns.len(), none.rows.len(), none.more),
            (2, 0, false)
        );
        assert!(
            !db.look("EXPLAIN SELECT * FROM ferns", 99, limit)
                .await
                .unwrap()
                .rows
                .is_empty()
        );

        let other = std::env::temp_dir().join("hive-other.db");
        let attach = format!("ATTACH '{}' AS other", other.display());
        for wrong in [
            "DELETE FROM ferns",
            "SELECT 1; DELETE FROM ferns",
            "SELECT 1; COMMIT; DELETE FROM ferns",
            "WITH gone AS (SELECT 1) DELETE FROM ferns",
            "WITH gone AS (DELETE FROM ferns RETURNING *) SELECT * FROM gone",
            "/* SELECT */ DROP TABLE ferns",
            "EXPLAIN ANALYZE DELETE FROM ferns",
            "COMMIT",
            "PRAGMA query_only = OFF",
            "SET TRANSACTION READ WRITE",
            "SELECT * INTO other FROM ferns",
            "SELECT set_config('transaction_read_only', 'off', false)",
            attach.as_str(),
            "SELECT * FROM nothing",
            "",
        ] {
            assert!(db.look(wrong, 9, limit).await.is_err(), "{wrong}");
        }
        let count: i64 = db
            .value("SELECT COUNT(*) FROM ferns", params![])
            .await
            .unwrap();
        assert_eq!(count, 3);

        // Something that never ends, and then everything still works.
        let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT COUNT(*) FROM n";
        let started = std::time::Instant::now();
        assert!(db.look(endless, 9, limit).await.is_err());
        assert!(started.elapsed().as_secs() < 5);
        db.run("INSERT INTO ferns VALUES ('new', 1)", params![])
            .await
            .unwrap();
        assert_eq!(
            db.look("SELECT * FROM ferns", 9, limit)
                .await
                .unwrap()
                .rows
                .len(),
            4
        );
    }
}
