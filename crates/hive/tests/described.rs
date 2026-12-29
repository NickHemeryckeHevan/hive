//! `#[derive(Schema)]`: checks before the handler, the API docs and the TypeScript client.

use std::collections::HashMap;

use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(rename_all = "kebab-case")]
enum State {
    Open,
    InProgress,
}

/// A thing to do.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: i64,
    /// Shown in the list.
    title: String,
    state: State,
    due_on: Option<String>,
    parts: Vec<Task>,
}

#[derive(Debug, Serialize, Deserialize, Schema)]
struct Address {
    #[check(not_blank)]
    city: String,
}

#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(rename_all = "camelCase")]
#[check(with = ends_after_start)]
struct NewTask {
    #[check(not_blank, max_length = 10)]
    title: String,
    #[check(email, message = "is not an address we can mail to")]
    owner: Option<String>,
    #[check(min = 1, max = 5)]
    #[serde(default = "one")]
    priority: u8,
    #[check(one_of("red", "blue"))]
    color: Option<String>,
    #[check(with = no_spaces)]
    #[serde(default)]
    slug: String,
    #[serde(default)]
    #[check(max_length = 2)]
    addresses: Vec<Address>,
    starts_at: Option<i64>,
    ends_at: Option<i64>,
}

fn one() -> u8 {
    1
}

fn no_spaces(raw: &str) -> Result<(), &'static str> {
    if raw.contains(' ') {
        Err("can't have spaces")
    } else {
        Ok(())
    }
}

fn ends_after_start(task: &NewTask, problems: &mut Problems) {
    if task.ends_at < task.starts_at {
        problems.field("endsAt", |p| p.add("must be after the start"));
    }
}

#[derive(Debug, Serialize, Deserialize, Schema)]
struct Page<T> {
    items: Vec<T>,
    total: usize,
}

#[derive(Debug, Serialize, Deserialize, Schema)]
struct Filter {
    #[check(min = 1)]
    page: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Shape {
    Circle {
        #[check(min = 0)]
        radius: f64,
    },
    Nothing,
}

#[derive(Debug, Serialize, Deserialize)]
struct Secretive {
    x: i64,
}

/// All tasks, newest first.
///
/// Twenty at a time.
#[get("/tasks", blueprint = api)]
async fn list_tasks(_filter: Query<Filter>) -> Reply<Json<Page<Task>>> {
    Json(Page {
        items: vec![],
        total: 0,
    })
}

#[get("/tasks/<int:id>", blueprint = api)]
async fn get_task(id: i64) -> Reply<Json<Task>> {
    if id == 0 {
        abort!(404, "no such task");
    }
    if id == 1 {
        return Err(HttpError::from_u16(410, "gone"));
    }
    Json(Task {
        id,
        title: "x".into(),
        state: State::InProgress,
        due_on: None,
        parts: vec![],
    })
}

#[post("/tasks", blueprint = api)]
async fn create_task(new: Json<NewTask>) -> Reply<Created<Task>> {
    if new.title == "taken" {
        return Err(invalid("title", "is already in use"));
    }
    Created(Task {
        id: 2,
        title: new.title.clone(),
        state: State::Open,
        due_on: None,
        parts: vec![],
    })
}

#[delete("/tasks/<int:id>", blueprint = api)]
async fn delete_task(id: i64) -> Reply<()> {
    let _ = id;
}

#[post("/form", blueprint = api)]
async fn by_form(_new: Form<Address>) -> Reply<Json<Address>> {
    Json(Address { city: "x".into() })
}

#[post("/many", blueprint = api)]
async fn many(all: Json<HashMap<String, Address>>) -> Reply<Json<usize>> {
    Json(all.len())
}

#[post("/page", blueprint = api)]
async fn page_of(page: Json<Page<Address>>) -> Reply<Json<usize>> {
    Json(page.items.len())
}

#[post("/shape", blueprint = api)]
async fn shape(shape: Json<Shape>) -> Reply<Json<Shape>> {
    shape
}

#[post("/upload/<path:default>", blueprint = api)]
async fn upload(default: String, files: Files) -> Reply<String> {
    format!("{default} {}", files.iter().count())
}

#[post("/secretive", blueprint = api)]
async fn secretive(x: Json<Secretive>) -> Reply {
    json!(x.x)
}

#[get("/hidden", blueprint = api, docs = false)]
async fn hidden() -> &'static str {
    "hidden"
}

#[get("/page")]
async fn page() -> Html<&'static str> {
    Html("page")
}

fn app(debug: bool) -> App {
    App::new()
        .config(Config::new().set("DEBUG", debug))
        .with(ApiDocs::new().title("Tasks <3").only("/api"))
        .register_blueprint(Blueprint::new("api").url_prefix("/api"))
        // The same checks without a macro route.
        .post("/closure", |_: Json<Address>| async { "ok" })
        .post("/closure-list", |_: Json<Vec<Address>>| async { "ok" })
}

async fn problems(client: &TestClient, path: &str, body: serde_json::Value) -> serde_json::Value {
    let answer = client.post(path).json(&body).send().await;
    if answer.status().is_success() {
        return json!(null);
    }
    let body: serde_json::Value = answer.json();
    body["fields"].clone()
}

#[tokio::test]
async fn bad_input_never_reaches_the_handler() {
    let client = TestClient::from_app(app(false));
    let good = client
        .post("/api/tasks")
        .json(&json!({ "title": "ok" }))
        .send()
        .await;
    good.assert_status(201);
    assert_eq!(good.json::<Task>().title, "ok");

    let bad = json!({
        "title": "much too long", "owner": "nobody", "priority": 9, "color": "green", "slug": "a b",
        "addresses": [{ "city": "Gent" }, { "city": " " }, { "city": "x" }],
        "startsAt": 5, "endsAt": 4,
    });
    let answer = client.post("/api/tasks").json(&bad).send().await;
    answer.assert_status(422);
    assert_eq!(
        answer.json::<serde_json::Value>()["fields"],
        json!({
            "title": "must be at most 10 characters",
            "owner": "is not an address we can mail to",
            "priority": "must be at most 5",
            "color": "must be one of: red, blue",
            "slug": "can't have spaces",
            "addresses": "must have at most 2 items",
            "addresses.1.city": "is required",
            "endsAt": "must be after the start",
        })
    );

    let p = |path: &'static str, body| problems(&client, path, body);
    assert_eq!(
        p("/api/tasks", json!({ "title": "taken" })).await,
        json!({ "title": "is already in use" })
    );
    // Not even readable: also said per field.
    assert_eq!(
        p("/api/tasks", json!({})).await,
        json!({ "title": "is required" })
    );
    let wrong = p(
        "/api/tasks",
        json!({ "title": "a", "addresses": [{ "city": 1 }] }),
    )
    .await;
    assert_eq!(
        wrong["addresses[0].city"]
            .as_str()
            .or(wrong["addresses.0.city"].as_str()),
        Some("invalid type: integer `1`, expected a string"),
        "{wrong}"
    );

    // In lists, maps, generic types, enums, forms and routes made with a closure too.
    let blank = json!({ "city": "" });
    let required = "is required";
    assert_eq!(
        p("/api/many", json!({ "a": blank })).await,
        json!({ "a.city": required })
    );
    assert_eq!(
        p("/api/page", json!({ "items": [blank], "total": 1 })).await,
        json!({ "items.0.city": required })
    );
    assert_eq!(
        p("/closure", blank.clone()).await,
        json!({ "city": required })
    );
    assert_eq!(
        p("/closure-list", json!([blank])).await,
        json!({ "0.city": required })
    );
    let shape = json!({ "kind": "circle", "radius": -1 });
    assert_eq!(
        p("/api/shape", shape).await,
        json!({ "radius": "must be at least 0" })
    );
    assert_eq!(
        p("/api/shape", json!({ "kind": "nothing" })).await,
        json!(null)
    );
    client
        .post("/api/form")
        .form(&[("city", " ")])
        .send()
        .await
        .assert_status(422);
    client
        .post("/api/form")
        .form(&[("city", "Gent")])
        .send()
        .await
        .assert_status(200);

    for (query, status) in [
        ("", 200),
        ("?page=2", 200),
        ("?page=0", 422),
        ("?page=NaN", 422),
        ("?page=x", 400),
    ] {
        let answer = client.get(format!("/api/tasks{query}")).send().await;
        answer.assert_status(status);
    }
}

#[tokio::test]
async fn typed_answers() {
    let client = TestClient::from_app(app(false));
    let get = |id: u8| client.get(format!("/api/tasks/{id}")).send();
    assert_eq!(
        get(5).await.json::<serde_json::Value>()["state"],
        "in-progress"
    );
    get(0).await.assert_status(404);
    get(1).await.assert_status(410);
    client
        .delete("/api/tasks/5")
        .send()
        .await
        .assert_status(200);
}

#[tokio::test]
async fn openapi_and_docs() {
    let client = TestClient::from_app(app(true));
    let api: serde_json::Value = client.get("/docs/openapi.json").send().await.json();
    let schemas = &api["components"]["schemas"];
    assert_eq!(schemas["Task"]["description"], "A thing to do.");
    assert_eq!(
        schemas["Task"]["required"],
        json!(["id", "title", "state", "parts"])
    );
    assert_eq!(
        schemas["Task"]["properties"]["parts"]["items"]["$ref"],
        "#/components/schemas/Task"
    );
    assert_eq!(schemas["State"]["enum"], json!(["open", "in-progress"]));
    let title = &schemas["NewTask"]["properties"]["title"];
    assert_eq!(
        (&title["minLength"], &title["maxLength"]),
        (&json!(1), &json!(10))
    );
    assert_eq!(schemas["NewTask"]["properties"]["priority"]["maximum"], 5);
    assert_eq!(
        schemas["NewTask"]["properties"]["color"]["enum"],
        json!(["red", "blue", null])
    );

    let list = &api["paths"]["/api/tasks"]["get"];
    assert_eq!(list["summary"], "All tasks, newest first.");
    assert_eq!(list["description"], "Twenty at a time.");
    let answer = &list["responses"]["200"]["content"]["application/json"]["schema"];
    assert_eq!(answer["$ref"], "#/components/schemas/PageTask");
    assert!(api["paths"]["/api/tasks"]["post"]["responses"]["201"].is_object());
    assert_eq!(
        api["paths"]["/api/secretive"]["post"]["x-hive-undescribed"],
        json!(["Secretive"])
    );
    assert!(api["paths"].get("/api/hidden").is_none() && api["paths"].get("/page").is_none());

    let page = client.get("/docs/").send().await;
    assert!(page.text().contains("Tasks &lt;3"));
    client.get("/docs").send().await.assert_status(308);
    let production = TestClient::from_app(app(false));
    production.get("/docs/").send().await.assert_status(404);
    production
        .get("/docs/openapi.json")
        .send()
        .await
        .assert_status(404);
}

#[tokio::test]
async fn typescript() {
    let client = TestClient::from_app(app(true));
    let ts = client.get("/docs/client.ts").send().await.text();
    for line in [
        "export type State = \"open\" | \"in-progress\";",
        "  dueOn?: string | null;",
        "  parts: Task[];",
        "listTasks: (query?: Filter) => call<PageTask>(\"GET\", \"/api/tasks\", \"json\", { query }),",
        "getTask: (id: number) => call<Task>(\"GET\", `/api/tasks/${encodeURIComponent(id)}`, \"json\"),",
        "createTask: (json: NewTask) => call<Task>(\"POST\", \"/api/tasks\", \"json\", { json }),",
        "deleteTask: (id: number) => call<void>(",
        "many: (json: Record<string, Address>) => call<number>(",
        "upload: (default_: string, files: FormData) => call<string>(\"POST\", `/api/upload/${escapePath(default_)}`",
    ] {
        assert!(ts.contains(line), "{line}\n\n{ts}");
    }
    // To check it with the real TypeScript compiler, as CI does.
    if let Some(file) = std::env::var_os("HIVE_TEST_CLIENT") {
        std::fs::write(file, ts).unwrap();
    }
}
