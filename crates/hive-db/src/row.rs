//! Rows that come out of a query, into your own types.

use std::sync::Arc;

use serde::Deserializer;
use serde::de::value::{Error, SeqDeserializer};
use serde::de::{
    DeserializeOwned, DeserializeSeed, Error as _, IntoDeserializer, MapAccess, Visitor,
};
use serde::forward_to_deserialize_any;
use serde_json::Value;

use crate::{DbError, Result};

/// One value out of the database.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)] // without a database feature
pub(crate) enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Json(Value),
}

/// One row. You normally ask for your own type instead.
#[derive(Debug, Clone)]
pub struct Row {
    pub(crate) names: Arc<[String]>,
    pub(crate) cells: Vec<Cell>,
}

impl Row {
    /// Turn the row into a struct, a tuple, or the type of its only column.
    #[allow(clippy::should_implement_trait)]
    pub fn into<T: DeserializeOwned>(self) -> Result<T> {
        T::deserialize(RowReader(self)).map_err(|e| DbError::Row(e.to_string()))
    }
}

struct RowReader(Row);

impl RowReader {
    fn only(self) -> Result<Cell, Error> {
        let count = self.0.cells.len();
        match self.0.cells.into_iter().next() {
            Some(cell) if count == 1 => Ok(cell),
            _ => Err(Error::custom(format!(
                "the query gives {count} columns, but the type is a single value"
            ))),
        }
    }
}

macro_rules! first_column {
    ($($method:ident)+) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            self.only()?.$method(visitor)
        }
    )+};
}

impl<'de> Deserializer<'de> for RowReader {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let Row { names, cells } = self.0;
        visitor.visit_map(Columns {
            names,
            cells: cells.into_iter(),
            at: 0,
        })
    }

    first_column! {
        deserialize_bool deserialize_i8 deserialize_i16 deserialize_i32 deserialize_i64
        deserialize_u8 deserialize_u16 deserialize_u32 deserialize_u64 deserialize_f32
        deserialize_f64 deserialize_char deserialize_str deserialize_string deserialize_bytes
        deserialize_byte_buf
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0.cells.as_slice() {
            [Cell::Null] => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.only()?.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_seq(SeqDeserializer::new(self.0.cells.into_iter()))
    }

    /// `Vec<T>` for a row: the list in its only column.
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.only()?.deserialize_seq(visitor)
    }

    forward_to_deserialize_any! {
        i128 u128 unit unit_struct tuple_struct map struct identifier ignored_any
    }
}

struct Columns {
    names: Arc<[String]>,
    cells: std::vec::IntoIter<Cell>,
    at: usize,
}

impl<'de> MapAccess<'de> for Columns {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        if self.cells.len() == 0 {
            return Ok(None);
        }
        let name = self.names[self.at].as_str();
        self.at += 1;
        seed.deserialize(IntoDeserializer::<Error>::into_deserializer(name))
            .map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        let cell = self.cells.next().unwrap_or(Cell::Null);
        seed.deserialize(cell).map_err(|e| {
            let name = &self.names[self.at - 1];
            Error::custom(format!("column `{name}`: {e}"))
        })
    }
}

impl<'de> IntoDeserializer<'de, Error> for Cell {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl Cell {
    /// Lists and objects are kept as JSON: `jsonb` in Postgres, text in SQLite.
    fn into_json(self) -> Result<Value, Error> {
        match self {
            Self::Json(value) => Ok(value),
            Self::Text(text) => serde_json::from_str(&text)
                .map_err(|e| Error::custom(format!("expected JSON in this text: {e}"))),
            Self::Bytes(bytes) => Ok(bytes.into()),
            other => Err(Error::custom(format!("expected JSON, found {other:?}"))),
        }
    }
}

macro_rules! out_of_json {
    ($($method:ident($($arg:ident: $ty:ty),*))+) => {$(
        fn $method<V: Visitor<'de>>(self, $($arg: $ty,)* visitor: V) -> Result<V::Value, Error> {
            self.into_json()?.$method($($arg,)* visitor).map_err(Error::custom)
        }
    )+};
}

impl<'de> Deserializer<'de> for Cell {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Self::Null => visitor.visit_unit(),
            Self::Bool(b) => visitor.visit_bool(b),
            Self::Int(n) => visitor.visit_i64(n),
            Self::Float(n) => visitor.visit_f64(n),
            Self::Text(s) => visitor.visit_string(s),
            // As a list of numbers, which both `Vec<u8>` and JSON can take.
            Self::Bytes(b) => visitor.visit_seq(SeqDeserializer::new(b.into_iter())),
            Self::Json(v) => v.deserialize_any(visitor).map_err(Error::custom),
        }
    }

    /// SQLite keeps true and false as 1 and 0.
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Self::Int(n @ (0 | 1)) => visitor.visit_bool(n == 1),
            other => other.deserialize_any(visitor),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Self::Null | Self::Json(Value::Null) => visitor.visit_none(),
            other => visitor.visit_some(other),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        match self {
            // One of a few words, or an enum with content that SQLite kept as text.
            Self::Text(text) if !text.starts_with('{') => {
                visitor.visit_enum(IntoDeserializer::<Error>::into_deserializer(text))
            }
            other => other
                .into_json()?
                .deserialize_enum(name, variants, visitor)
                .map_err(Error::custom),
        }
    }

    out_of_json! {
        deserialize_seq()
        deserialize_tuple(len: usize)
        deserialize_tuple_struct(name: &'static str, len: usize)
        deserialize_map()
        deserialize_struct(name: &'static str, fields: &'static [&'static str])
    }

    forward_to_deserialize_any! {
        i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct identifier ignored_any
    }
}
