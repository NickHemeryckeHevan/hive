#![doc = include_str!("../README.md")]

#[cfg(feature = "admin")]
mod table;

use std::sync::Arc;
use std::time::Duration;

use hive_core::{App, Component, HttpError};
use mongodb::options::ClientOptions;
use mongodb::{Client, Database};
use tokio::sync::OnceCell;

pub use mongodb::bson::{self, doc, oid::ObjectId};
pub use mongodb::{self, Collection};
#[cfg(feature = "admin")]
pub use table::MongoTable;

/// How long it may take to find a server, or a page would wait for half a minute.
const PATIENCE: Duration = Duration::from_secs(5);

/// The MongoDB of the app. A copy of it is the same one.
#[derive(Clone)]
pub struct Mongo(Arc<Inner>);

struct Inner {
    /// `Err` when there is none; told when the app starts.
    url: Result<String, String>,
    found: OnceCell<Database>,
}

/// The MongoDB of this app, in a handler, job or other background work.
///
/// # Panics
/// Outside those, or when the app has no `Mongo`.
pub fn mongo() -> Database {
    let mongo = hive_core::state::<Mongo>();
    let found = mongo.0.found.get().cloned();
    found.expect("MongoDB is ready once the app has started")
}

impl Mongo {
    /// The database in the environment variable `MONGODB_URL`.
    pub fn from_env() -> Self {
        let url = std::env::var("MONGODB_URL").ok();
        let url = url.filter(|url| !url.trim().is_empty());
        Self::new(url.ok_or_else(|| {
            "set MONGODB_URL, for example to mongodb://127.0.0.1:27017/app".to_string()
        }))
    }

    /// The database at this address: `mongodb://user:password@host/name`.
    pub fn open(url: impl Into<String>) -> Self {
        Self::new(Ok(url.into()))
    }

    fn new(url: Result<String, String>) -> Self {
        let found = OnceCell::new();
        Self(Arc::new(Inner { url, found }))
    }

    /// The database, also before the app has started. In a handler [`mongo()`](mongo) is shorter.
    pub async fn database(&self) -> Result<Database, HttpError> {
        let open = || async {
            let wrong = |why: &str| HttpError::internal(format!("MongoDB: {why}"));
            let url = self.0.url.as_deref().map_err(|why| wrong(why))?;
            // Not the error of the parser: it can repeat the password.
            let mut options = ClientOptions::parse(url.trim()).await.map_err(|_| {
                wrong("the address is not like mongodb://user:password@host/name, or its name is not found")
            })?;
            options.server_selection_timeout.get_or_insert(PATIENCE);
            options.connect_timeout.get_or_insert(PATIENCE);
            let name = options.default_database.clone();
            let client = Client::with_options(options)?;
            Ok::<_, HttpError>(client.database(name.as_deref().unwrap_or("app")))
        };
        self.0.found.get_or_try_init(open).await.cloned()
    }

    /// Whether it answers.
    pub async fn ping(&self) -> Result<(), HttpError> {
        let database = self.database().await?;
        database.run_command(doc! { "ping": 1 }).await?;
        Ok(())
    }
}

impl Component for Mongo {
    fn register(self, app: App) -> App {
        let (start, check) = (self.clone(), self.clone());
        app.state(self)
            .on_start(move |_| {
                let mongo = start.clone();
                async move { mongo.ping().await }
            })
            .health_check("mongodb", move || {
                let mongo = check.clone();
                async move { mongo.ping().await }
            })
    }
}
