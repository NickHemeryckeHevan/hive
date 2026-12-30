//! Postgres.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use bytes::{BufMut, BytesMut};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use deadpool_postgres::{Manager, ManagerConfig, Object, RecyclingMethod, Runtime};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use tokio_postgres::SimpleQueryMessage;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{Format, FromSql, IsNull, Kind, ToSql, Type, to_sql_checked};

use crate::look::{Seen, cut};
use crate::migrate::{File, TABLE, to_run};
use crate::row::Cell;
use crate::{DbError, Param, Result, Row};

#[derive(Clone)]
pub(crate) struct Pool(deadpool_postgres::Pool);

impl Pool {
    pub fn new(url: &str, max: usize) -> Result<Self> {
        let (url, root) = without_root_cert(url);
        // The error of the parser is not shown: it can repeat the password.
        let config = url.parse::<tokio_postgres::Config>().map_err(|_| {
            DbError::Connect("the address is not like postgres://user:password@host/name".into())
        })?;
        let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls(root.as_deref())?);
        let recycling_method = RecyclingMethod::Fast;
        let manager = Manager::from_config(config, tls, ManagerConfig { recycling_method });
        let wait = Some(Duration::from_secs(10));
        let pool = deadpool_postgres::Pool::builder(manager)
            .max_size(max)
            .wait_timeout(wait)
            .create_timeout(wait)
            .runtime(Runtime::Tokio1)
            .build();
        pool.map(Self).map_err(|e| DbError::Connect(e.to_string()))
    }

    async fn connection(&self) -> Result<Object> {
        self.0.get().await.map_err(|e| {
            let text = full_text(&e);
            let hint = match text.contains("UnknownIssuer") {
                true => {
                    "; this computer does not trust the certificate of the database, add \
                     ?sslrootcert=file.pem to the address"
                }
                false => "",
            };
            DbError::Connect(format!("{text}{hint}"))
        })
    }

    pub async fn ask(&self, sql: &str, params: Vec<Param>) -> Result<Vec<Row>> {
        ask(&self.connection().await?, sql, &params).await
    }

    pub async fn run(&self, sql: &str, params: Vec<Param>) -> Result<u64> {
        run(&self.connection().await?, sql, &params).await
    }

    pub async fn begin(&self) -> Result<Tx> {
        let conn = self.connection().await?;
        let tx = Tx(Some(Box::new(conn)));
        batch(tx.conn()?, "BEGIN").await?;
        Ok(tx)
    }

    pub async fn look(
        &self,
        sql: &str,
        explains: bool,
        most: usize,
        limit: Duration,
    ) -> Result<Seen> {
        // Never committed: when this is dropped, however that comes, everything is undone.
        let tx = self.begin().await?;
        let conn = tx.conn()?;
        let millis = limit.as_millis();
        batch(conn, "SET TRANSACTION READ ONLY").await?;
        batch(conn, &format!("SET LOCAL statement_timeout = {millis}")).await?;
        // Postgres refuses more than one question here, so what follows is one too.
        let one = conn.prepare(sql).await.map_err(|e| explain(e, sql))?;
        if !one.params().is_empty() {
            return Err(DbError::query("write the value itself, and not $1", sql));
        }
        let columns = one.columns().iter().map(|c| c.name().to_string()).collect();
        // As text, so it doesn't matter which type something has.
        let rows = match explains {
            true => conn.simple_query(sql).await,
            false => {
                // Bit by bit, or a large table would first come in whole.
                let open = format!("DECLARE hive_look NO SCROLL CURSOR FOR {sql}");
                batch(conn, &open).await?;
                conn.simple_query(&format!("FETCH {} FROM hive_look", most + 1))
                    .await
            }
        };
        let mut seen = Seen {
            columns,
            ..Seen::default()
        };
        for message in rows.map_err(|e| explain(e, sql))? {
            let SimpleQueryMessage::Row(row) = message else {
                continue;
            };
            if seen.rows.len() == most {
                seen.more = true;
                break;
            }
            let read = |i| row.get(i).map(|text: &str| cut(text.to_string()));
            seen.rows.push((0..row.len()).map(read).collect());
        }
        tx.end("ROLLBACK").await?;
        Ok(seen)
    }

    pub async fn migrate(&self, files: Vec<File>) -> Result<()> {
        let tx = self.begin().await?;
        // Another server that starts now waits here until this one is done.
        batch(tx.conn()?, "SELECT pg_advisory_xact_lock(4849374)").await?;
        batch(tx.conn()?, TABLE).await?;
        let done = tx
            .ask("SELECT name, sum FROM hive_migrations", Vec::new())
            .await?;
        let done = done
            .into_iter()
            .map(Row::into)
            .collect::<Result<Vec<_>>>()?;
        for file in to_run(files, &done)? {
            let ran = tx.conn()?.batch_execute(&file.sql).await;
            ran.map_err(|e| DbError::Migration(format!("{}.sql: {}", file.name, full_text(&e))))?;
            tx.run(
                "INSERT INTO hive_migrations (name, sum) VALUES ($1, $2)",
                vec![file.name.as_str().into(), file.sum.as_str().into()],
            )
            .await?;
            tracing::info!("migration {} done", file.name);
        }
        tx.end("COMMIT").await
    }
}

/// Holds its connection until the end. If it is dropped before that the connection is closed, on
/// which Postgres undoes everything.
pub(crate) struct Tx(Option<Box<Object>>);

impl Tx {
    fn conn(&self) -> Result<&Object> {
        let gone = || DbError::Connect("the connection is gone".into());
        self.0.as_deref().ok_or_else(gone)
    }

    pub async fn ask(&self, sql: &str, params: Vec<Param>) -> Result<Vec<Row>> {
        ask(self.conn()?, sql, &params).await
    }

    pub async fn run(&self, sql: &str, params: Vec<Param>) -> Result<u64> {
        run(self.conn()?, sql, &params).await
    }

    pub async fn end(mut self, how: &'static str) -> Result<()> {
        let status = self.conn()?.simple_query(how).await;
        status.map_err(|e| explain(e, how))?;
        // Only now can someone else use the connection.
        drop(self.0.take());
        Ok(())
    }
}

impl Drop for Tx {
    fn drop(&mut self) {
        if let Some(conn) = self.0.take() {
            drop(Object::take(*conn));
        }
    }
}

async fn batch(conn: &Object, sql: &str) -> Result<()> {
    conn.batch_execute(sql).await.map_err(|e| explain(e, sql))
}

/// Which columns come back is asked again for every query, so a column that was added meanwhile
/// is no problem.
async fn ask(conn: &Object, sql: &str, params: &[Param]) -> Result<Vec<Row>> {
    let stmt = conn
        .prepare_cached(sql)
        .await
        .map_err(|e| explain(e, sql))?;
    let params = fitting(params, stmt.params().len(), sql)?;
    let rows = match conn.query(&stmt, &params).await {
        // The table changed since this connection saw it: look again, once.
        Err(e) if e.code() == Some(&SqlState::FEATURE_NOT_SUPPORTED) => {
            conn.statement_cache.clear();
            conn.query(sql, &params).await
        }
        other => other,
    };
    let rows = rows.map_err(|e| explain(e, sql))?;
    let names: Arc<[String]> = stmt
        .columns()
        .iter()
        .map(|c| c.name().to_string())
        .collect();
    rows.iter()
        .map(|row| {
            let read = |i: usize| {
                row.try_get::<_, Cell>(i).map_err(|e| {
                    let column = &row.columns()[i];
                    DbError::Row(format!("column `{}`: {}", column.name(), full_text(&e)))
                })
            };
            let names = match row.len() == names.len() {
                true => Arc::clone(&names),
                false => row.columns().iter().map(|c| c.name().to_string()).collect(),
            };
            let cells = (0..row.len()).map(read).collect::<Result<_>>()?;
            Ok(Row { names, cells })
        })
        .collect()
}

async fn run(conn: &Object, sql: &str, params: &[Param]) -> Result<u64> {
    let stmt = conn
        .prepare_cached(sql)
        .await
        .map_err(|e| explain(e, sql))?;
    let params = fitting(params, stmt.params().len(), sql)?;
    conn.execute(&stmt, &params)
        .await
        .map_err(|e| explain(e, sql))
}

fn fitting<'a>(
    params: &'a [Param],
    wanted: usize,
    sql: &str,
) -> Result<Vec<&'a (dyn ToSql + Sync)>> {
    if params.len() != wanted {
        let text = format!("{} values given, {wanted} needed", params.len());
        return Err(DbError::query(text, sql));
    }
    Ok(params.iter().map(|p| p as &(dyn ToSql + Sync)).collect())
}

/// Everything is sent as text, the way you would type it: Postgres knows which type it needs and
/// reads it itself. So a number, date, uuid or enum all work without a type of their own here.
impl ToSql for Param {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        match self {
            Self::Null => return Ok(IsNull::Yes),
            Self::Bytes(bytes) => {
                out.put_slice(b"\\x");
                for byte in bytes {
                    out.put_slice(format!("{byte:02x}").as_bytes());
                }
            }
            // A plain text or number for a jsonb column is a JSON value too.
            Self::Text(_) if *ty == Type::JSON || *ty == Type::JSONB => {
                out.put_slice(self.to_json().to_string().as_bytes());
            }
            other => out.put_slice(plain(other).as_bytes()),
        }
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

fn plain(param: &Param) -> String {
    match param {
        Param::Null => "NULL".into(),
        Param::Bool(b) => b.to_string(),
        Param::Int(n) => n.to_string(),
        Param::Float(n) => n.to_string(),
        Param::Text(s) => s.clone(),
        Param::Bytes(_) => String::new(),
        Param::Json(v) => v.to_string(),
        Param::List(all) => {
            let items = all.iter().map(|item| match item {
                Param::Null => "NULL".to_string(),
                other => {
                    let text = plain(other).replace('\\', "\\\\").replace('"', "\\\"");
                    format!("\"{text}\"")
                }
            });
            format!("{{{}}}", items.collect::<Vec<_>>().join(","))
        }
    }
}

impl<'a> FromSql<'a> for Cell {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        if let Kind::Domain(inner) = ty.kind() {
            return Self::from_sql(inner, raw);
        }
        if let Kind::Array(item) = ty.kind() {
            let list = Vec::<Option<Cell>>::from_sql(ty, raw)
                .map_err(|e| format!("list of {}: {e}", item.name()))?;
            return Ok(Self::Json(list.into_iter().map(as_json).collect()));
        }
        if let Kind::Enum(_) = ty.kind() {
            return Ok(Self::Text(std::str::from_utf8(raw)?.to_string()));
        }
        let time = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
        Ok(match *ty {
            Type::BOOL => Self::Bool(bool::from_sql(ty, raw)?),
            Type::INT2 => Self::Int(i16::from_sql(ty, raw)?.into()),
            Type::INT4 => Self::Int(i32::from_sql(ty, raw)?.into()),
            Type::INT8 => Self::Int(i64::from_sql(ty, raw)?),
            Type::OID => Self::Int(u32::from_sql(ty, raw)?.into()),
            Type::FLOAT4 => Self::Float(f32::from_sql(ty, raw)?.to_string().parse()?),
            Type::FLOAT8 => Self::Float(f64::from_sql(ty, raw)?),
            Type::NUMERIC => numeric(raw)?,
            Type::JSON | Type::JSONB => Self::Json(serde_json::Value::from_sql(ty, raw)?),
            Type::UUID => Self::Text(uuid::Uuid::from_sql(ty, raw)?.to_string()),
            Type::BYTEA => Self::Bytes(raw.to_vec()),
            Type::TIMESTAMPTZ => Self::Text(time(DateTime::from_sql(ty, raw)?)),
            Type::TIMESTAMP => {
                let at = NaiveDateTime::from_sql(ty, raw)?;
                Self::Text(at.format("%Y-%m-%dT%H:%M:%S%.f").to_string())
            }
            Type::DATE => Self::Text(NaiveDate::from_sql(ty, raw)?.to_string()),
            Type::TIME => Self::Text(NaiveTime::from_sql(ty, raw)?.to_string()),
            _ if <String as FromSql>::accepts(ty) => Self::Text(String::from_sql(ty, raw)?),
            _ => return Err(format!("type {ty} can't be read; write it as column::text").into()),
        })
    }

    fn from_sql_null(_: &Type) -> Result<Self, Box<dyn Error + Sync + Send>> {
        Ok(Self::Null)
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

fn as_json(cell: Option<Cell>) -> serde_json::Value {
    match cell {
        None | Some(Cell::Null) => serde_json::Value::Null,
        Some(Cell::Bool(b)) => b.into(),
        Some(Cell::Int(n)) => n.into(),
        Some(Cell::Float(n)) => n.into(),
        Some(Cell::Text(s)) => s.into(),
        Some(Cell::Bytes(b)) => b.into(),
        Some(Cell::Json(v)) => v,
    }
}

/// `SUM(...)` of whole numbers gives this type. It is sent as groups of four digits; whole numbers
/// stay whole, others become a float.
fn numeric(raw: &[u8]) -> Result<Cell, Box<dyn Error + Sync + Send>> {
    let word = |i: usize| -> Result<i32, Box<dyn Error + Sync + Send>> {
        let pair = raw.get(i * 2..i * 2 + 2).ok_or("broken number")?;
        Ok(i16::from_be_bytes([pair[0], pair[1]]).into())
    };
    let (groups, weight, sign) = (word(0)?, word(1)?, word(2)? as u16);
    match sign {
        0x0000 | 0x4000 => {}
        0xC000 => return Ok(Cell::Float(f64::NAN)),
        0xD000 => return Ok(Cell::Float(f64::INFINITY)),
        _ => return Ok(Cell::Float(f64::NEG_INFINITY)),
    }
    let mut text = String::from(if sign == 0x4000 { "-" } else { "" });
    let group = |i: i32| match (0..groups).contains(&i) {
        true => word(4 + i as usize),
        false => Ok(0),
    };
    for i in 0..=weight.max(0) {
        let digits = if weight < 0 { 0 } else { group(i)? };
        text.push_str(&format!("{digits:04}"));
    }
    if groups - 1 > weight {
        text.push('.');
        for i in (weight + 1).min(0)..groups {
            if i > weight {
                text.push_str(&format!("{:04}", group(i)?));
            }
        }
    }
    let whole = text
        .split_once('.')
        .is_none_or(|(_, rest)| rest.bytes().all(|b| b == b'0'));
    let int = text.split('.').next().and_then(|n| n.parse::<i64>().ok());
    match int {
        Some(n) if whole => Ok(Cell::Int(n)),
        _ => Ok(Cell::Float(text.parse()?)),
    }
}

/// tokio-postgres doesn't know `sslrootcert` and would refuse the address.
fn without_root_cert(url: &str) -> (String, Option<String>) {
    let Some((base, query)) = url.split_once('?') else {
        return (url.to_string(), None);
    };
    let (mut kept, mut root) = (Vec::new(), None);
    for pair in query.split('&') {
        match pair.strip_prefix("sslrootcert=") {
            Some(file) => root = Some(file.to_string()),
            None => kept.push(pair),
        }
    }
    let url = if kept.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", kept.join("&"))
    };
    (url, root)
}

fn tls(root: Option<&str>) -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    match root {
        Some(file) => {
            let bad =
                |e: &dyn std::fmt::Display| DbError::Connect(format!("sslrootcert {file}: {e}"));
            for cert in CertificateDer::pem_file_iter(file).map_err(|e| bad(&e))? {
                roots.add(cert.map_err(|e| bad(&e))?).map_err(|e| bad(&e))?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    // Said here, as a program with two of these can't choose by itself.
    // ring and not aws-lc: that one needs a C compiler and cmake to build.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| DbError::Connect(e.to_string()))?;
    Ok(config.with_root_certificates(roots).with_no_client_auth())
}

fn full_text(err: &dyn Error) -> String {
    let mut text = err.to_string();
    let mut next = err.source();
    while let Some(cause) = next {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        next = cause.source();
    }
    text
}

fn explain(err: tokio_postgres::Error, sql: &str) -> DbError {
    let Some(db) = err.as_db_error() else {
        return DbError::query(full_text(&err), sql);
    };
    let mut text = db.message().to_string();
    if let Some(more) = db.detail().or(db.hint()) {
        text.push_str(&format!(" ({more})"));
    }
    match db.code() {
        code if *code == SqlState::UNIQUE_VIOLATION => DbError::Duplicate(text),
        code if code.code().starts_with("23") => DbError::Refused(text),
        _ => DbError::query(text, sql),
    }
}
