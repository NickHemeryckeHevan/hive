//! SQLite, on threads where waiting is allowed.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rusqlite::types::{ToSqlOutput, ValueRef};
use rusqlite::{Connection, ErrorCode, Statement, ToSql};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::look::{Seen, cut};
use crate::migrate::{File, TABLE, to_run};
use crate::row::Cell;
use crate::{DbError, Param, Result, Row};

#[derive(Clone)]
pub(crate) struct Pool(Arc<Shared>);

struct Shared {
    path: String,
    idle: Mutex<Vec<Connection>>,
    turns: Arc<Semaphore>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|e| Err(DbError::Connect(format!("the work broke off: {e}"))))
}

/// A connection taken from the pool. When dropped it goes back, and a transaction that is still
/// open is undone.
struct Lease {
    conn: Option<Connection>,
    pool: Pool,
    _turn: OwnedSemaphorePermit,
}

impl Lease {
    fn conn(&self) -> Result<&Connection> {
        let gone = || DbError::Connect("the connection is gone".into());
        self.conn.as_ref().ok_or_else(gone)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && (conn.is_autocommit() || conn.execute_batch("ROLLBACK").is_ok())
        {
            locked(&self.pool.0.idle).push(conn);
        }
    }
}

impl Pool {
    /// `path` is what follows `sqlite:`.
    pub fn new(path: &str, max: usize) -> Self {
        let path = path.strip_prefix("//").unwrap_or(path).to_string();
        // Every connection to `:memory:` has its own empty database, so there can be only one.
        let max = if path == ":memory:" { 1 } else { max };
        Self(Arc::new(Shared {
            path,
            idle: Mutex::new(Vec::new()),
            turns: Arc::new(Semaphore::new(max)),
        }))
    }

    fn connect(&self) -> Result<Connection> {
        let path = self.0.path.as_str();
        if path.is_empty() {
            let text = "sqlite: needs a file name, like sqlite:app.db";
            return Err(DbError::Connect(text.into()));
        }
        if path != ":memory:"
            && let Some(folder) = Path::new(path).parent()
        {
            std::fs::create_dir_all(folder)
                .map_err(|e| DbError::Connect(format!("{path}: {e}")))?;
        }
        let open = || -> rusqlite::Result<Connection> {
            let conn = Connection::open(path)?;
            conn.busy_timeout(Duration::from_secs(5))?;
            use_wal(&conn)?;
            conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
            Ok(conn)
        };
        open().map_err(|e| DbError::Connect(format!("{path}: {e}")))
    }

    /// Do `work` with a connection. It is only given back when that is done, also if nobody waits
    /// for the answer any more.
    async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(Lease) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let turn = Arc::clone(&self.0.turns).acquire_owned();
        let turn = match tokio::time::timeout(Duration::from_secs(10), turn).await {
            Ok(Ok(turn)) => turn,
            _ => return Err(DbError::Connect("all connections stayed busy".into())),
        };
        let pool = self.clone();
        blocking(move || {
            let idle = locked(&pool.0.idle).pop();
            let conn = Some(match idle {
                Some(conn) => conn,
                None => pool.connect()?,
            });
            work(Lease {
                conn,
                pool,
                _turn: turn,
            })
        })
        .await
    }

    pub async fn ask(&self, sql: &str, params: Vec<Param>) -> Result<Vec<Row>> {
        let sql = sql.to_string();
        self.with(move |lease| ask(lease.conn()?, &sql, &params))
            .await
    }

    pub async fn run(&self, sql: &str, params: Vec<Param>) -> Result<u64> {
        let sql = sql.to_string();
        self.with(move |lease| run(lease.conn()?, &sql, &params))
            .await
    }

    pub async fn look(&self, sql: &str, most: usize, limit: Duration) -> Result<Seen> {
        let sql = sql.to_string();
        // Only to stop it: this connection is not used for anything else meanwhile.
        let (tell, stop) = tokio::sync::oneshot::channel();
        let work = self.with(move |lease| {
            let conn = lease.conn()?;
            let _ = tell.send(conn.get_interrupt_handle());
            batch(conn, "PRAGMA query_only = ON")?;
            let seen = look(conn, &sql, most);
            batch(conn, "PRAGMA query_only = OFF")?;
            seen
        });
        tokio::pin!(work);
        let late = async {
            let Ok(handle) = stop.await else {
                return std::future::pending().await;
            };
            tokio::time::sleep(limit).await;
            handle.interrupt();
        };
        tokio::select! {
            seen = &mut work => seen,
            () = late => work.await.map_err(|e| match e {
                DbError::Query { sql, .. } => {
                    let message = format!("stopped after {} seconds", limit.as_secs());
                    DbError::Query { message, sql }
                }
                other => other,
            }),
        }
    }

    pub async fn begin(&self) -> Result<Tx> {
        self.with(|lease| {
            // Take the right to write now: asking for it halfway can fail.
            batch(lease.conn()?, "BEGIN IMMEDIATE")?;
            Ok(Tx(Arc::new(Mutex::new(lease))))
        })
        .await
    }

    pub async fn migrate(&self, files: Vec<File>) -> Result<()> {
        self.with(move |lease| {
            let conn = lease.conn()?;
            // To change a table SQLite makes a new one and drops the old, which must not take
            // everything that refers to it along. This can't be set inside a transaction.
            batch(conn, "PRAGMA foreign_keys = OFF")?;
            let result = migrate(conn, files);
            if !conn.is_autocommit() {
                batch(conn, "ROLLBACK")?;
            }
            batch(conn, "PRAGMA foreign_keys = ON")?;
            result
        })
        .await
    }
}

pub(crate) struct Tx(Arc<Mutex<Lease>>);

impl Tx {
    pub async fn ask(&self, sql: &str, params: Vec<Param>) -> Result<Vec<Row>> {
        let (lease, sql) = (Arc::clone(&self.0), sql.to_string());
        blocking(move || ask(locked(&lease).conn()?, &sql, &params)).await
    }

    pub async fn run(&self, sql: &str, params: Vec<Param>) -> Result<u64> {
        let (lease, sql) = (Arc::clone(&self.0), sql.to_string());
        blocking(move || run(locked(&lease).conn()?, &sql, &params)).await
    }

    pub async fn end(self, how: &'static str) -> Result<()> {
        blocking(move || batch(locked(&self.0).conn()?, how)).await
    }
}

/// WAL: readers and a writer don't wait for each other. It is a property of the file, so only the
/// first connection ever changes it. SQLite doesn't wait its turn for this one, so do it here.
fn use_wal(conn: &Connection) -> rusqlite::Result<()> {
    let start = Instant::now();
    loop {
        let set = conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
        match set {
            Err(e) if is_busy(&e) && start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

fn is_busy(err: &rusqlite::Error) -> bool {
    let code = err.sqlite_error_code();
    matches!(
        code,
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

fn migrate(conn: &Connection, files: Vec<File>) -> Result<()> {
    batch(conn, "BEGIN IMMEDIATE")?; // another server that starts now waits here
    batch(conn, TABLE)?;
    let done = ask(conn, "SELECT name, sum FROM hive_migrations", &[])?;
    let done = done
        .into_iter()
        .map(Row::into)
        .collect::<Result<Vec<_>>>()?;
    for file in to_run(files, &done)? {
        conn.execute_batch(&file.sql)
            .map_err(|e| DbError::Migration(format!("{}.sql: {e}", file.name)))?;
        if conn.is_autocommit() {
            let text = format!("{}.sql: leave out BEGIN and COMMIT", file.name);
            return Err(DbError::Migration(text));
        }
        let ran = [file.name.as_str().into(), file.sum.as_str().into()];
        run(
            conn,
            "INSERT INTO hive_migrations (name, sum) VALUES ($1, $2)",
            &ran,
        )?;
        tracing::info!("migration {} done", file.name);
    }
    if let Some(broken) = ask(conn, "PRAGMA foreign_key_check", &[])?.first() {
        let text = format!("rows refer to something that is gone: {:?}", broken.cells);
        return Err(DbError::Migration(text));
    }
    batch(conn, "COMMIT")
}

fn batch(conn: &Connection, sql: &str) -> Result<()> {
    conn.execute_batch(sql).map_err(|e| explain(e, sql))
}

fn look(conn: &Connection, sql: &str, most: usize) -> Result<Seen> {
    let mut stmt = conn.prepare(sql).map_err(|e| explain(e, sql))?;
    if !stmt.readonly() {
        return Err(DbError::query("this changes something", sql));
    }
    let columns = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let mut seen = Seen {
        columns,
        ..Seen::default()
    };
    let count = seen.columns.len();
    let mut rows = stmt.raw_query();
    while let Some(row) = rows.next().map_err(|e| explain(e, sql))? {
        if seen.rows.len() == most {
            seen.more = true;
            break;
        }
        let read = |i| {
            Ok(match row.get_ref(i).map_err(|e| explain(e, sql))? {
                ValueRef::Null => None,
                ValueRef::Integer(n) => Some(n.to_string()),
                ValueRef::Real(n) => Some(n.to_string()),
                ValueRef::Text(text) => Some(cut(String::from_utf8_lossy(text).into_owned())),
                ValueRef::Blob(bytes) => Some(format!("({} bytes)", bytes.len())),
            })
        };
        seen.rows.push((0..count).map(read).collect::<Result<_>>()?);
    }
    Ok(seen)
}

fn ask(conn: &Connection, sql: &str, params: &[Param]) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(sql).map_err(|e| explain(e, sql))?;
    bind(&mut stmt, sql, params)?;

    let names: Arc<[String]> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    // SQLite has no true/false and no JSON; the word used when making the table tells.
    let kinds: Vec<Kind> = stmt
        .columns()
        .iter()
        .map(|column| match column.decl_type() {
            Some(t) if t.to_ascii_uppercase().starts_with("BOOL") => Kind::Bool,
            Some(t) if t.to_ascii_uppercase().starts_with("JSON") => Kind::Json,
            _ => Kind::Other,
        })
        .collect();

    let mut out = Vec::new();
    let mut rows = stmt.raw_query();
    while let Some(row) = rows.next().map_err(|e| explain(e, sql))? {
        let mut cells = Vec::with_capacity(kinds.len());
        for (i, kind) in kinds.iter().enumerate() {
            let value = row.get_ref(i).map_err(|e| explain(e, sql))?;
            cells.push(cell(value, *kind));
        }
        out.push(Row {
            names: Arc::clone(&names),
            cells,
        });
    }
    Ok(out)
}

fn run(conn: &Connection, sql: &str, params: &[Param]) -> Result<u64> {
    let mut stmt = conn.prepare_cached(sql).map_err(|e| explain(e, sql))?;
    bind(&mut stmt, sql, params)?;
    if stmt.column_count() == 0 {
        let changed = stmt.raw_execute().map_err(|e| explain(e, sql))?;
        return Ok(changed as u64);
    }
    // `… RETURNING`: only done once all rows are read.
    let (mut rows, mut count) = (stmt.raw_query(), 0);
    while rows.next().map_err(|e| explain(e, sql))?.is_some() {
        count += 1;
    }
    Ok(count)
}

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Json,
    Other,
}

fn cell(value: ValueRef<'_>, kind: Kind) -> Cell {
    match (value, kind) {
        (ValueRef::Null, _) => Cell::Null,
        (ValueRef::Integer(n @ (0 | 1)), Kind::Bool) => Cell::Bool(n == 1),
        (ValueRef::Integer(n), _) => Cell::Int(n),
        (ValueRef::Real(n), _) => Cell::Float(n),
        (ValueRef::Text(raw), Kind::Json)
            if serde_json::from_slice::<serde_json::Value>(raw).is_ok() =>
        {
            Cell::Json(serde_json::from_slice(raw).unwrap_or_default())
        }
        (ValueRef::Text(raw), _) => Cell::Text(String::from_utf8_lossy(raw).into_owned()),
        (ValueRef::Blob(raw), _) => Cell::Bytes(raw.to_vec()),
    }
}

/// `$2` is just a name to SQLite, numbered by where it first appears. Give it the second value, as
/// in Postgres.
fn bind(stmt: &mut Statement<'_>, sql: &str, params: &[Param]) -> Result<()> {
    let mut used = 0;
    for place in 1..=stmt.parameter_count() {
        let number = match stmt.parameter_name(place) {
            Some(name) => name.trim_start_matches(['$', '?']).parse::<usize>().ok(),
            None => Some(place), // a bare `?`
        };
        let param = number.and_then(|n| params.get(n.checked_sub(1)?));
        let (Some(number), Some(param)) = (number, param) else {
            let text = format!("no value for {}", stmt.parameter_name(place).unwrap_or("?"));
            return Err(DbError::query(text, sql));
        };
        used = used.max(number);
        stmt.raw_bind_parameter(place, param)
            .map_err(|e| explain(e, sql))?;
    }
    if used < params.len() {
        let text = format!("{} values given, but only {used} used", params.len());
        return Err(DbError::query(text, sql));
    }
    Ok(())
}

impl ToSql for Param {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            Self::Null => ToSqlOutput::Borrowed(ValueRef::Null),
            Self::Bool(b) => i64::from(*b).into(),
            Self::Int(n) => (*n).into(),
            Self::Float(n) => (*n).into(),
            Self::Text(s) => ToSqlOutput::Borrowed(ValueRef::Text(s.as_bytes())),
            Self::Bytes(b) => ToSqlOutput::Borrowed(ValueRef::Blob(b)),
            Self::Json(_) | Self::List(_) => self.to_json().to_string().into(),
        })
    }
}

fn explain(err: rusqlite::Error, sql: &str) -> DbError {
    use rusqlite::ffi;
    let message = err.to_string();
    match err.sqlite_error() {
        Some(e) if e.code == ErrorCode::ConstraintViolation => match e.extended_code {
            ffi::SQLITE_CONSTRAINT_UNIQUE
            | ffi::SQLITE_CONSTRAINT_PRIMARYKEY
            | ffi::SQLITE_CONSTRAINT_ROWID => DbError::Duplicate(message),
            _ => DbError::Refused(message),
        },
        _ => DbError::query(message, sql),
    }
}
