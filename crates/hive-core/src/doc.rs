//! What the route macros know about a handler: its doc comment, what it takes and what it
//! returns. The API docs and TypeScript client are made from this.

use std::marker::PhantomData;

use crate::schema::{Schema, SchemaRef};

/// Everything known about a route besides its rule. Empty for routes added with a closure.
#[derive(Debug, Clone, Default)]
pub struct RouteDoc {
    /// The doc comment above the handler.
    pub text: &'static str,
    pub inputs: Vec<InputDoc>,
    pub output: OutputDoc,
    /// Made by a route macro and not hidden with `docs = false`.
    pub listed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Json,
    Form,
    Query,
    /// An upload (`Files`).
    Files,
}

/// Something a handler takes, apart from the values in its URL.
#[derive(Debug, Clone)]
pub struct InputDoc {
    pub kind: InputKind,
    /// The type as written in the code.
    pub rust: &'static str,
    /// `None` when the type does not derive `Schema`.
    pub schema: Option<SchemaRef>,
}

/// What a handler answers with, as far as its return type tells.
#[derive(Debug, Clone, Default)]
pub enum OutputDoc {
    /// `-> Reply`, or a type that says nothing about the content.
    #[default]
    Unknown,
    /// JSON; the schema is `None` when the type does not derive `Schema`.
    Json {
        status: u16,
        rust: &'static str,
        schema: Option<SchemaRef>,
    },
    /// No content, `-> Reply<()>` or `StatusCode`.
    Empty,
    Text,
    Html,
    /// Live events ([`Events`](crate::Events)).
    Events,
}

/// Lets the macros ask "does this type derive Schema?" without requiring it: the method on
/// `Probe<T>` is only there when it does, otherwise the one on `&Probe<T>` is found.
#[doc(hidden)]
pub struct Probe<T>(PhantomData<fn() -> T>);

impl<T> Probe<T> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(PhantomData)
    }
}

#[doc(hidden)]
pub trait WithSchema {
    fn schema_ref(&self) -> Option<SchemaRef>;
}

impl<T: Schema + 'static> WithSchema for Probe<T> {
    fn schema_ref(&self) -> Option<SchemaRef> {
        Some(SchemaRef::of::<T>())
    }
}

#[doc(hidden)]
pub trait WithoutSchema {
    fn schema_ref(&self) -> Option<SchemaRef> {
        None
    }
}

impl<T> WithoutSchema for &Probe<T> {}
