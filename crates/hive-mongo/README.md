# hive-mongo

MongoDB in a Hive app. It gives the official driver one address, a connection that is opened when the app starts, and a health
check. The rest is the driver itself.

```toml
hive = { …, features = ["mongodb"] }
```

```rust
use hive::hive_mongo::Collection;
use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Plant {
    name: String,
    price: f64,
}

#[get("/plants/<name>")]
async fn plant(name: String) -> Reply {
    let plants: Collection<Plant> = mongo().collection("plants");
    let plant = plants.find_one(doc! { "name": name }).await?.or_404()?;
    Ok(json!(plant).into_response())
}

fn app() -> App {
    App::new().with(Mongo::from_env())
}
# app();
```

The address is `MONGODB_URL`: `mongodb://user:password@host/name` or `mongodb+srv://…`. The name behind the `/` is the
database; without one it is `app`.

**Never put text from a visitor in a filter as a whole document**, only as a value, as above. `{ "$ne": null }` in place of a
password would fit everyone.

## In the admin panel

With the feature `admin`, a collection can be a model:

```rust
use hive::hive_mongo::MongoTable;
use hive::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, AdminModel)]
struct Plant {
    id: String, // the `_id` in MongoDB
    name: String,
    price: f64,
}

fn panel(mongo: Mongo) -> Admin {
    Admin::new().model::<Plant>(MongoTable::new(mongo, "plants"))
}
# let _ = panel;
```

Fields that are in MongoDB and not in your struct stay as they are when someone saves.
