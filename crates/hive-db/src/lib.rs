//! SQLite and Postgres with the same code.
//!
//! ```ignore
//! App::new().with(Db::from_env().migrations(migrations!("migrations")))
//!
//! #[get("/tasks/<int:id>")]
//! async fn task(id: i64) -> Reply<Json<Task>> {
//!     let task = db().one("SELECT * FROM tasks WHERE id = $1", params![id]).await?;
//!     Json(task.or_404()?)
//! }
//! ```
//!
//! You write plain SQL. Columns land in the fields of your struct by name.

#[cfg(not(any(feature = "sqlite", feature = "postgres")))]
compile_error!("choose a database: add the feature `sqlite` or `postgres` to `hive`");

#[cfg(any(feature = "sqlite", feature = "postgres"))]
mod look;
mod migrate;
mod param;
#[cfg(feature = "postgres")]
mod postgres;
mod row;
#[cfg(feature = "sqlite")]
mod sqlite;

use std::sync::{Arc, OnceLock};

use hive_core::{App, Component, HttpError};
use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub use look::Seen;
pub use migrate::Migrations;
pub use param::Param;
pub use row::Row;

/// What can go wrong with the database. With `?` in a handler it becomes a 500; the details go to
/// the log only.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("can't reach the database: {0}")]
    Connect(String),
    /// Something with this value already exists (`UNIQUE` or primary key).
    #[error("this already exists: {0}")]
    Duplicate(String),
    /// Another rule of a table: a reference to something that isn't there, a missing value, …
    #[error("a rule of the table refused this: {0}")]
    Refused(String),
    #[error("{message}\n  in: {sql}")]
    Query { message: String, sql: String },
    /// The answer does not fit the type you asked for.
    #[error("the answer does not fit: {0}")]
    Row(String),
    #[error("migration: {0}")]
    Migration(String),
}

impl DbError {
    /// Whether something with this value already exists, to tell the visitor instead of failing:
    ///
    /// ```ignore
    /// match db().insert::<User>("users", &new).await {
    ///     Err(e) if e.is_duplicate() => return Err(invalid("email", "is already in use")),
    ///     other => Created(other?),
    /// }
    /// ```
    pub fn is_duplicate(&self) -> bool {
        matches!(self, Self::Duplicate(_))
    }

    #[allow(dead_code)] // without a database feature
    pub(crate) fn query(message: impl std::fmt::Display, sql: &str) -> Self {
        Self::Query {
            message: message.to_string(),
            sql: sql.trim().chars().take(500).collect(),
        }
    }
}

pub type Result<T, E = DbError> = std::result::Result<T, E>;

/// The database of the app. Cheap to clone; connections are opened when needed and used again.
#[derive(Clone)]
pub struct Db(Arc<Inner>);

struct Inner {
    /// `Err` when the address makes no sense; told at the first use, so building an app never
    /// panics.
    url: Result<String, String>,
    max: usize,
    migrations: Option<Migrations>,
    pool: OnceLock<Pool>,
}

#[derive(Clone)]
#[allow(dead_code)] // without a database feature
enum Pool {
    #[cfg(feature = "sqlite")]
    Sqlite(sqlite::Pool),
    #[cfg(feature = "postgres")]
    Postgres(postgres::Pool),
}

/// The database of this app, in a handler, job or other background work.
///
/// # Panics
/// Outside those, or when the app has no `Db`.
pub fn db() -> Db {
    Db::clone(&hive_core::state::<Db>())
}

impl Db {
    /// The database in the environment variable `DATABASE_URL`: `sqlite:app.db` or
    /// `postgres://user:password@host/name`.
    pub fn from_env() -> Self {
        let url = std::env::var("DATABASE_URL")
            .ok()
            .filter(|url| !url.is_empty());
        Self::new(url.ok_or_else(|| {
            "set DATABASE_URL, for example to sqlite:app.db or postgres://user:password@host/name"
                .to_string()
        }))
    }

    /// The database at this address; see [`Db::from_env`].
    ///
    /// Postgres uses TLS when the server offers it, and always with `?sslmode=require`. The
    /// certificate must then be one this computer trusts, or the one in `?sslrootcert=file.pem`
    /// (Amazon RDS has its own to download).
    pub fn open(url: impl Into<String>) -> Self {
        Self::new(Ok(url.into()))
    }

    /// An empty SQLite database that only exists as long as the app: for tests.
    pub fn memory() -> Self {
        Self::open("sqlite::memory:")
    }

    fn new(url: Result<String, String>) -> Self {
        Self(Arc::new(Inner {
            url,
            max: 10,
            migrations: None,
            pool: OnceLock::new(),
        }))
    }

    fn change(self, change: impl FnOnce(&mut Inner)) -> Self {
        let mut inner = Inner {
            url: self.0.url.clone(),
            max: self.0.max,
            migrations: self.0.migrations,
            pool: OnceLock::new(),
        };
        change(&mut inner);
        Self(Arc::new(inner))
    }

    /// The most connections open at once (10).
    pub fn max_connections(self, max: usize) -> Self {
        self.change(|db| db.max = max.max(1))
    }

    /// Bring the tables up to date when the app starts: runs the `.sql` files that did not run
    /// yet, in order of their names. With several servers only one does it.
    pub fn migrations(self, migrations: Migrations) -> Self {
        self.change(|db| db.migrations = Some(migrations))
    }

    fn pool(&self) -> Result<&Pool> {
        if let Some(pool) = self.0.pool.get() {
            return Ok(pool);
        }
        let url = self
            .0
            .url
            .as_ref()
            .map_err(|e| DbError::Connect(e.clone()))?;
        let (kind, _rest) = url.split_once(':').unwrap_or((url, ""));
        let pool = match kind {
            #[cfg(feature = "sqlite")]
            "sqlite" => Pool::Sqlite(sqlite::Pool::new(_rest, self.0.max)),
            #[cfg(feature = "postgres")]
            "postgres" | "postgresql" => Pool::Postgres(postgres::Pool::new(url, self.0.max)?),
            #[allow(unreachable_patterns)] // with both features on
            "sqlite" | "postgres" | "postgresql" => {
                let feature = if kind == "sqlite" {
                    "sqlite"
                } else {
                    "postgres"
                };
                return Err(DbError::Connect(format!(
                    "switch on the feature `{feature}` of hive for this address"
                )));
            }
            // Not the address itself: it may hold a password.
            _ => {
                return Err(DbError::Connect(
                    "the address must start with sqlite: or postgres://".into(),
                ));
            }
        };
        Ok(self.0.pool.get_or_init(|| pool))
    }

    /// The file of SQLite, as it was given. `None` for Postgres and for a database in memory.
    pub fn file(&self) -> Option<&std::path::Path> {
        let path = self.0.url.as_ref().ok()?.strip_prefix("sqlite:")?;
        let path = path.strip_prefix("//").unwrap_or(path);
        (path != ":memory:" && !path.is_empty()).then(|| path.as_ref())
    }

    pub fn is_postgres(&self) -> bool {
        let url = self.0.url.as_deref().unwrap_or_default();
        url.starts_with("postgres")
    }

    /// Several changes that happen together or not at all. Nothing is kept until
    /// [`Tx::commit`]; dropping it, also by `?`, undoes everything.
    pub async fn begin(&self) -> Result<Tx> {
        match self.pool()? {
            #[cfg(feature = "sqlite")]
            Pool::Sqlite(pool) => Ok(Tx(TxInner::Sqlite(pool.begin().await?))),
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => Ok(Tx(TxInner::Postgres(pool.begin().await?))),
        }
    }

    /// Bring the tables up to date now. The app does this itself when it starts.
    pub async fn migrate(&self) -> Result<()> {
        let Some(migrations) = self.0.migrations else {
            return Ok(());
        };
        let files = migrations.files()?;
        match self.pool()? {
            #[cfg(feature = "sqlite")]
            Pool::Sqlite(pool) => pool.migrate(files).await,
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => pool.migrate(files).await,
        }
    }

    /// Ask something that a person typed, and get at most `most` rows as text. It only reads: the
    /// database itself refuses to change anything. It is one question, that starts with SELECT, WITH, VALUES or
    /// EXPLAIN, and it is stopped after `limit`.
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    pub async fn look(&self, sql: &str, most: usize, limit: std::time::Duration) -> Result<Seen> {
        let sql = look::question(sql);
        let word = look::first_word(sql);
        if !["SELECT", "WITH", "VALUES", "EXPLAIN"].contains(&word.as_str()) {
            let why = "only questions that start with SELECT, WITH, VALUES or EXPLAIN";
            return Err(DbError::query(why, sql));
        }
        match self.pool()? {
            #[cfg(feature = "sqlite")]
            Pool::Sqlite(pool) => pool.look(sql, most, limit).await,
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => pool.look(sql, word == "EXPLAIN", most, limit).await,
        }
    }

    async fn ask(&self, _sql: &str, _params: Vec<Param>) -> Result<Vec<Row>> {
        match self.pool()? {
            #[cfg(feature = "sqlite")]
            Pool::Sqlite(pool) => pool.ask(_sql, _params).await,
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => pool.ask(_sql, _params).await,
        }
    }

    async fn change_rows(&self, _sql: &str, _params: Vec<Param>) -> Result<u64> {
        match self.pool()? {
            #[cfg(feature = "sqlite")]
            Pool::Sqlite(pool) => pool.run(_sql, _params).await,
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => pool.run(_sql, _params).await,
        }
    }
}

/// A transaction; see [`Db::begin`].
pub struct Tx(TxInner);

#[allow(dead_code)] // without a database feature
enum TxInner {
    #[cfg(feature = "sqlite")]
    Sqlite(sqlite::Tx),
    #[cfg(feature = "postgres")]
    Postgres(postgres::Tx),
}

impl Tx {
    /// Keep everything done in this transaction.
    pub async fn commit(self) -> Result<()> {
        match self.0 {
            #[cfg(feature = "sqlite")]
            TxInner::Sqlite(tx) => tx.end("COMMIT").await,
            #[cfg(feature = "postgres")]
            TxInner::Postgres(tx) => tx.end("COMMIT").await,
        }
    }

    /// Undo it. Dropping does the same; this also tells whether it worked.
    pub async fn rollback(self) -> Result<()> {
        match self.0 {
            #[cfg(feature = "sqlite")]
            TxInner::Sqlite(tx) => tx.end("ROLLBACK").await,
            #[cfg(feature = "postgres")]
            TxInner::Postgres(tx) => tx.end("ROLLBACK").await,
        }
    }

    async fn ask(&self, _sql: &str, _params: Vec<Param>) -> Result<Vec<Row>> {
        match &self.0 {
            #[cfg(feature = "sqlite")]
            TxInner::Sqlite(tx) => tx.ask(_sql, _params).await,
            #[cfg(feature = "postgres")]
            TxInner::Postgres(tx) => tx.ask(_sql, _params).await,
        }
    }

    async fn change_rows(&self, _sql: &str, _params: Vec<Param>) -> Result<u64> {
        match &self.0 {
            #[cfg(feature = "sqlite")]
            TxInner::Sqlite(tx) => tx.run(_sql, _params).await,
            #[cfg(feature = "postgres")]
            TxInner::Postgres(tx) => tx.run(_sql, _params).await,
        }
    }
}

macro_rules! questions {
    ($($ty:ident),+) => {$(
        impl $ty {
            /// All rows. `T` is a struct with the names of the columns, a tuple, or for a single
            /// column just its type: `all::<String>("SELECT name FROM tags", params![])`.
            pub async fn all<T: DeserializeOwned>(&self, sql: &str, params: Vec<Param>) -> Result<Vec<T>> {
                self.ask(sql, params).await?.into_iter().map(Row::into).collect()
            }

            /// The first row, or `None`. In a handler: `.await?.or_404()?`.
            pub async fn one<T: DeserializeOwned>(&self, sql: &str, params: Vec<Param>) -> Result<Option<T>> {
                self.ask(sql, params).await?.into_iter().next().map(Row::into).transpose()
            }

            /// A single value that is always there, such as a count.
            pub async fn value<T: DeserializeOwned>(&self, sql: &str, params: Vec<Param>) -> Result<T> {
                let row = self.ask(sql, params).await?.into_iter().next();
                row.ok_or_else(|| DbError::Row(format!("no row came back from: {sql}")))?.into()
            }

            /// Change something; returns how many rows.
            pub async fn run(&self, sql: &str, params: Vec<Param>) -> Result<u64> {
                self.change_rows(sql, params).await
            }

            /// Add a row with the fields of a struct and return it as the database made it, with
            /// its id and default values: `let task: Task = db().insert("tasks", &new).await?`.
            pub async fn insert<T: DeserializeOwned>(&self, table: &str, new: &impl Serialize) -> Result<T> {
                let (sql, params) = param::insert(table, new)?;
                self.value(&sql, params).await
            }

            /// Change the fields that are in this struct and return the row, or `None` if there is
            /// none with this `id`. Fields left out by `skip_serializing_if` stay as they are.
            pub async fn update<T: DeserializeOwned>(
                &self,
                table: &str,
                id: impl Into<Param>,
                changes: &impl Serialize,
            ) -> Result<Option<T>> {
                let (sql, params) = param::update(table, id.into(), changes)?;
                self.one(&sql, params).await
            }
        }
    )+};
}

questions!(Db, Tx);

impl Component for Db {
    fn register(self, app: App) -> App {
        let (start, check) = (self.clone(), self.clone());
        app.state(self)
            .on_start(move |_| {
                let db = start.clone();
                async move {
                    db.value::<i64>("SELECT CAST(1 AS BIGINT)", params![])
                        .await?;
                    db.migrate().await
                }
            })
            .health_check("database", move || {
                let db = check.clone();
                async move {
                    db.value::<i64>("SELECT CAST(1 AS BIGINT)", params![])
                        .await?;
                    Ok::<_, HttpError>(())
                }
            })
    }
}

/// The values for `$1`, `$2`, … in a query: `params![id, &name, Some(3)]`. Always use these, and
/// never put a value in the SQL text yourself.
#[macro_export]
macro_rules! params {
    ($($value:expr),* $(,)?) => {
        ::std::vec::Vec::<$crate::Param>::from([$($crate::Param::from($value)),*])
    };
}
