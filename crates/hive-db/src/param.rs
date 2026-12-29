//! Values that go into a query.

use serde::Serialize;
use serde_json::Value;

use crate::{DbError, Result};

/// A value for `$1` in a query. Made by [`params!`](crate::params).
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Json(Value),
    /// For `= ANY($1)` in Postgres. SQLite gets a JSON list, for `IN (SELECT value FROM json_each($1))`.
    List(Vec<Param>),
}

impl Param {
    /// Any value as JSON, for a `jsonb` column (`TEXT` in SQLite).
    pub fn json(value: &impl Serialize) -> Result<Self> {
        let json = serde_json::to_value(value);
        json.map(Self::Json)
            .map_err(|e| DbError::Row(e.to_string()))
    }

    /// A field of a struct for a column.
    fn of_field(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(b),
            Value::Number(n) => match n.as_i64() {
                Some(n) => Self::Int(n),
                None => Self::Float(n.as_f64().unwrap_or(f64::NAN)),
            },
            Value::String(s) => Self::Text(s),
            other => Self::Json(other),
        }
    }

    #[allow(dead_code)] // without a database feature
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => (*b).into(),
            Self::Int(n) => (*n).into(),
            Self::Float(n) => (*n).into(),
            Self::Text(s) => s.clone().into(),
            Self::Bytes(b) => b.clone().into(),
            Self::Json(v) => v.clone(),
            Self::List(all) => all.iter().map(Self::to_json).collect(),
        }
    }
}

macro_rules! from {
    ($($ty:ty => $make:expr),+ $(,)?) => {$(
        impl From<$ty> for Param {
            fn from(value: $ty) -> Self {
                #[allow(clippy::redundant_closure_call)]
                ($make)(value)
            }
        }
    )+};
}

from! {
    bool => Param::Bool,
    i8 => |n| Param::Int(i64::from(n)),
    i16 => |n| Param::Int(i64::from(n)),
    i32 => |n| Param::Int(i64::from(n)),
    i64 => Param::Int,
    u8 => |n| Param::Int(i64::from(n)),
    u16 => |n| Param::Int(i64::from(n)),
    u32 => |n| Param::Int(i64::from(n)),
    // Too large for a database number: the database will say so.
    u64 => |n: u64| i64::try_from(n).map_or_else(|_| Param::Text(n.to_string()), Param::Int),
    usize => |n: usize| Param::from(n as u64),
    f32 => |n| Param::Float(f64::from(n)),
    f64 => Param::Float,
    &str => |s: &str| Param::Text(s.to_string()),
    String => Param::Text,
    &String => |s: &String| Param::Text(s.clone()),
    Vec<u8> => Param::Bytes,
    &[u8] => |b: &[u8]| Param::Bytes(b.to_vec()),
    Value => Param::Json,
    &Value => |v: &Value| Param::Json(v.clone()),
    uuid::Uuid => |id: uuid::Uuid| Param::Text(id.to_string()),
    Vec<i64> => |all: Vec<i64>| Param::List(all.into_iter().map(Param::Int).collect()),
    Vec<String> => |all: Vec<String>| Param::List(all.into_iter().map(Param::Text).collect()),
    &[i64] => |all: &[i64]| Param::List(all.iter().copied().map(Param::Int).collect()),
    &[String] => |all: &[String]| Param::List(all.iter().cloned().map(Param::Text).collect()),
    &i64 => |n: &i64| Param::Int(*n),
    &bool => |b: &bool| Param::Bool(*b),
}

impl<T: Into<Param>> From<Option<T>> for Param {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}

impl<'a, T> From<&'a Option<T>> for Param
where
    T: Clone + Into<Param>,
{
    fn from(value: &'a Option<T>) -> Self {
        value.clone().into()
    }
}

/// The fields of a struct as columns and values.
fn columns(value: &impl Serialize) -> Result<Vec<(String, Param)>> {
    match serde_json::to_value(value) {
        Ok(Value::Object(fields)) => fields
            .into_iter()
            .map(|(name, value)| Ok((quoted(&name)?, Param::of_field(value))))
            .collect(),
        Ok(_) => Err(DbError::Row("expected a struct with named fields".into())),
        Err(e) => Err(DbError::Row(e.to_string())),
    }
}

/// Names of tables and columns can't be sent as `$1`, so only let plain ones through.
fn quoted(name: &str) -> Result<String> {
    let plain =
        |part: &str| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_');
    if !name.split('.').all(plain) {
        return Err(DbError::Row(format!(
            "`{name}` can't be the name of a table or column"
        )));
    }
    Ok(format!("\"{}\"", name.replace('.', "\".\"")))
}

pub(crate) fn insert(table: &str, new: &impl Serialize) -> Result<(String, Vec<Param>)> {
    let table = quoted(table)?;
    let (names, params): (Vec<_>, Vec<_>) = columns(new)?.into_iter().unzip();
    if names.is_empty() {
        return Ok((
            format!("INSERT INTO {table} DEFAULT VALUES RETURNING *"),
            params,
        ));
    }
    let places: Vec<String> = (1..=names.len()).map(|n| format!("${n}")).collect();
    let sql = format!(
        "INSERT INTO {table} ({}) VALUES ({}) RETURNING *",
        names.join(", "),
        places.join(", ")
    );
    Ok((sql, params))
}

pub(crate) fn update(
    table: &str,
    id: Param,
    changes: &impl Serialize,
) -> Result<(String, Vec<Param>)> {
    let table = quoted(table)?;
    let (names, mut params): (Vec<_>, Vec<_>) = columns(changes)?.into_iter().unzip();
    params.insert(0, id);
    if names.is_empty() {
        return Ok((format!("SELECT * FROM {table} WHERE id = $1"), params));
    }
    let sets: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{name} = ${}", i + 2))
        .collect();
    let sql = format!(
        "UPDATE {table} SET {} WHERE id = $1 RETURNING *",
        sets.join(", ")
    );
    Ok((sql, params))
}
