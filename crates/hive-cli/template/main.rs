use hive::prelude::*;
use serde::{Deserialize, Serialize};

/// Something to do.
#[derive(Serialize, Deserialize, Schema)]
struct Task {
    id: i64,
    title: String,
    done: bool,
}

#[derive(Serialize, Deserialize, Schema)]
struct NewTask {
    #[check(not_blank, max_length = 200)]
    title: String,
}

#[get("/")]
async fn index() -> Reply {
    let tasks: Vec<Task> = db()
        .all("SELECT * FROM tasks ORDER BY id", params![])
        .await?;
    render_template!("index.html", title = "Welcome to Hive", tasks = tasks)
}

/// All tasks.
#[get("/tasks", blueprint = api)]
async fn list_tasks() -> Reply<Json<Vec<Task>>> {
    Json(
        db().all("SELECT * FROM tasks ORDER BY id", params![])
            .await?,
    )
}

/// Add a task.
#[post("/tasks", blueprint = api)]
async fn add_task(new: Json<NewTask>) -> Reply<Created<Task>> {
    Created(db().insert("tasks", &*new).await?)
}

/// Mark a task as done.
#[post("/tasks/<int:id>/done", blueprint = api)]
async fn finish_task(id: i64) -> Reply<Json<Task>> {
    let sql = "UPDATE tasks SET done = TRUE WHERE id = $1 RETURNING *";
    let task: Option<Task> = db().one(sql, params![id]).await?;
    Json(task.or_404()?)
}

/// Runs every night at 3 (UTC).
#[daily("03:00")]
async fn clean_up() -> Reply<()> {
    db().run("DELETE FROM tasks WHERE done", params![]).await?;
}

fn app(config: Config, db: Db) -> App {
    // Everything marked #[get], #[post], #[daily], ... registers itself.
    App::new()
        .config(config)
        .with(RequestLog)
        .with(Health::new()) // /health and /health/ready
        .with(SecurityHeaders::new())
        .with(Compression)
        .with(RateLimit::per_minute(600))
        // .with(Cors::allow("https://app.example.com")) // a frontend on another address
        .with(SessionConfig::default()) // signed with HIVE_SECRET_KEY
        .with(db.migrations(migrations!("migrations")))
        .with(Jobs::new())
        .with(Templates::from_dir("templates"))
        .with(StaticFiles::new("/static", "static"))
        .with(ApiDocs::new().only("/api")) // /docs/, while developing
        .register_blueprint(Blueprint::new("api").url_prefix("/api"))
}

#[tokio::main]
async fn main() -> Result<(), HiveError> {
    // The database is DATABASE_URL, which `hive run` reads from .env.
    app(Config::new(), Db::from_env())
        .run("127.0.0.1:5000")
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tasks() {
        let config = Config::new().set("SECRET_KEY", "test");
        let client = TestClient::from_app(app(config, Db::memory()));

        let empty = client
            .post("/api/tasks")
            .json(&json!({ "title": " " }))
            .send()
            .await;
        empty.assert_status(422);
        let made = client
            .post("/api/tasks")
            .json(&json!({ "title": "Try Hive" }))
            .send()
            .await;
        made.assert_status(201);
        let task: Task = client.post("/api/tasks/1/done").send().await.json();
        assert!(task.done);
    }
}
