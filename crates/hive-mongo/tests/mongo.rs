//! With a real MongoDB, in HIVE_TEST_MONGODB: `mongodb://127.0.0.1:27017`.

use hive::hive_mongo::{Collection, MongoTable};
use hive::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, AdminModel)]
struct Plant {
    id: String,
    name: String,
    price: f64,
}

#[get("/plants/<name>")]
async fn plant(name: String) -> Reply {
    let plants: Collection<Value> = mongo().collection("plants");
    let plant = plants.find_one(doc! { "name": name }).await?.or_404()?;
    Ok(json!(plant["price"]).into_response())
}

fn app(mongo: Mongo) -> App {
    let admin = Admin::new()
        .front(Front::app("/nonexistent/admin.html"))
        .guard("/login", || async { Some("rosa".to_string()) })
        .model::<Plant>(MongoTable::new(mongo.clone(), "plants"));
    let config = Config::new().set("SECRET_KEY", "k");
    let app = App::new().config(config).with(SessionConfig::default());
    app.with(mongo).with(admin)
}

#[tokio::test]
async fn a_collection_in_an_app_and_its_panel() {
    let Ok(url) = std::env::var("HIVE_TEST_MONGODB") else {
        return;
    };
    let mongo = Mongo::open(format!("{url}/hive_{}", uuid::Uuid::new_v4().simple()));
    mongo.ping().await.unwrap();
    let c = TestClient::from_app(app(mongo.clone()));
    c.get("/plants/fern").send().await.assert_status(404);

    let items = "/admin/api/models/plants/items";
    let new = json!({ "values": { "name": "fern", "price": "12.5" } });
    let r = c.post(items).json(&new).send().await;
    assert!(r.status().is_success(), "{}", r.text());
    assert_eq!(c.get("/plants/fern").send().await.text(), "12.5");

    // Something the model doesn't know stays.
    let plants = mongo
        .database()
        .await
        .unwrap()
        .collection::<hive::hive_mongo::bson::Document>("plants");
    let extra = doc! { "$set": { "shelf": 3 } };
    plants
        .update_one(doc! { "name": "fern" }, extra)
        .await
        .unwrap();
    let id = plants
        .find_one(doc! {})
        .await
        .unwrap()
        .unwrap()
        .get_object_id("_id")
        .unwrap()
        .to_hex();
    let item = format!("/admin/api/models/plants/item?id={id}");
    let change = json!({ "values": { "name": "tree fern", "price": "20" } });
    let r = c.put(&item).json(&change).send().await;
    r.assert_status(200);
    let now = plants.find_one(doc! {}).await.unwrap().unwrap();
    assert_eq!(
        (now.get_str("name").unwrap(), now.get_i32("shelf").unwrap()),
        ("tree fern", 3)
    );

    c.delete(&item).send().await.assert_status(200);
    c.get(&item).send().await.assert_status(404);
    mongo.database().await.unwrap().drop().await.unwrap();
}

#[tokio::test]
async fn a_wrong_address_is_told_without_the_password() {
    for url in ["postgres://user:secret@host", "mongodb://127.0.0.1:1/x"] {
        let started = std::time::Instant::now();
        let app = App::new().with(Mongo::open(url));
        let why = app.run("127.0.0.1:0").await.unwrap_err().to_string();
        assert!(!why.contains("secret"), "{why}");
        assert!(started.elapsed().as_secs() < 10);
    }
}
