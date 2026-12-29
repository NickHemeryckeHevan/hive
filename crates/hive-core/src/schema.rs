//! What a type looks like and which rules its values follow.
//!
//! `#[derive(Schema)]` writes this for your own types. It is used for two things: bodies, forms
//! and queries are checked before your handler runs, and the API docs (feature `docs`) and the
//! TypeScript types are made from it.

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

pub use serde_json::{Value, json};

use crate::error::HttpError;

/// A type that can be described as JSON Schema and can check its own values.
/// Use `#[derive(Schema)]`; writing it by hand is only needed for unusual types.
pub trait Schema {
    /// The JSON Schema. Types with a name put themselves in `types` and return a reference.
    fn schema(types: &mut Types) -> Value;

    /// Add what is wrong with this value to `problems`.
    fn check(&self, _problems: &mut Problems) {}
}

/// The named types collected while describing an API.
#[derive(Debug, Default)]
pub struct Types {
    names: HashMap<&'static str, String>,
    schemas: BTreeMap<String, Value>,
}

impl Types {
    pub fn new() -> Self {
        Self::default()
    }

    /// Describe a type once, under its own name, and refer to it from everywhere else. That also
    /// makes types that contain themselves possible.
    pub fn named<T: ?Sized>(&mut self, make: impl FnOnce(&mut Types) -> Value) -> Value {
        let rust = std::any::type_name::<T>();
        let name = match self.names.get(rust) {
            Some(name) => name.clone(),
            None => {
                // Two types called `Item` in different modules become `Item` and `Item2`.
                let short = short_name(rust);
                let taken = |name: &str| self.names.values().any(|n| n == name);
                let name = std::iter::once(short.clone())
                    .chain((2..).map(|n| format!("{short}{n}")))
                    .find(|name| !taken(name))
                    .unwrap_or(short);
                self.names.insert(rust, name.clone());
                let schema = make(self);
                self.schemas.insert(name.clone(), schema);
                name
            }
        };
        json!({ "$ref": format!("#/components/schemas/{name}") })
    }

    /// All named types, by name.
    pub fn into_schemas(self) -> BTreeMap<String, Value> {
        self.schemas
    }
}

/// `app::Page<app::Task>` → `PageTask`.
fn short_name(rust: &str) -> String {
    rust.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .filter_map(|path| path.rsplit("::").next())
        .map(|word| {
            let mut chars = word.chars();
            let first = chars.next().map(|c| c.to_uppercase().to_string());
            first.unwrap_or_default() + chars.as_str()
        })
        .collect()
}

/// What is wrong with a value, per field: `("address.city", "is required")`.
#[derive(Debug, Default)]
pub struct Problems {
    path: Vec<String>,
    found: Vec<(String, String)>,
}

impl Problems {
    /// Check something inside field `name`.
    pub fn field(&mut self, name: impl Into<String>, check: impl FnOnce(&mut Problems)) {
        self.path.push(name.into());
        check(self);
        self.path.pop();
    }

    /// Report a problem with the current field.
    pub fn add(&mut self, message: impl Into<String>) {
        self.found.push((self.path.join("."), message.into()));
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    /// `Err` with a 422 that names every field, unless all is well.
    pub fn into_result(self) -> Result<(), HttpError> {
        if self.found.is_empty() {
            return Ok(());
        }
        Err(HttpError::invalid_fields(self.found))
    }
}

/// A whole number stays whole: `1`, not `1.0`.
#[doc(hidden)]
pub fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// Check a value yourself, for example one that did not come from a request.
pub fn check<T: Schema + ?Sized>(value: &T) -> Result<(), HttpError> {
    let mut problems = Problems::default();
    value.check(&mut problems);
    problems.into_result()
}

// ---------------------------------------------------------------------------------------------
// Finding the checks of a type while handling a request

/// A type without its Rust type: how to describe it and check a value of it.
#[derive(Debug, Clone, Copy)]
pub struct SchemaRef {
    pub id: fn() -> TypeId,
    pub schema: fn(&mut Types) -> Value,
    pub check: fn(&dyn Any, &mut Problems),
}

impl SchemaRef {
    pub const fn of<T: Schema + 'static>() -> Self {
        fn check<T: Schema + 'static>(value: &dyn Any, problems: &mut Problems) {
            if let Some(value) = value.downcast_ref::<T>() {
                value.check(problems);
            }
        }
        Self {
            id: TypeId::of::<T>,
            schema: T::schema,
            check: check::<T>,
        }
    }
}

/// Submitted by `#[derive(Schema)]`, so `Json<T>`, `Form<T>` and `Query<T>` find the checks
/// without asking for `T: Schema`.
pub struct AutoSchema(pub SchemaRef);

inventory::collect!(AutoSchema);

type Check = fn(&dyn Any, &mut Problems);

fn checks() -> &'static HashMap<TypeId, Check> {
    static CHECKS: OnceLock<HashMap<TypeId, Check>> = OnceLock::new();
    CHECKS.get_or_init(|| {
        let derived = inventory::iter::<AutoSchema>.into_iter().map(|auto| auto.0);
        // Also what the routes take: `Json<Page<Task>>`, `Json<HashMap<String, Task>>`, …
        let of_routes = crate::auto::routes()
            .flat_map(|route| (route.make)().doc.inputs)
            .filter_map(|input| input.schema);
        derived
            .chain(of_routes)
            .map(|schema| ((schema.id)(), schema.check))
            .collect()
    })
}

/// The value itself, or a 422 when it breaks the rules of its type.
pub(crate) fn checked<T: 'static>(value: T) -> Result<T, HttpError> {
    if let Some(check) = checks().get(&TypeId::of::<T>()) {
        let mut problems = Problems::default();
        check(&value, &mut problems);
        problems.into_result()?;
    }
    Ok(value)
}

// ---------------------------------------------------------------------------------------------
// The rules `#[check(...)]` can ask for. Missing values (`None`) are always fine.

/// Text, also inside an `Option`.
pub trait Text {
    fn text(&self) -> Option<&str>;
}

impl Text for String {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl Text for Cow<'_, str> {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl<T: Text> Text for Option<T> {
    fn text(&self) -> Option<&str> {
        self.as_ref().and_then(Text::text)
    }
}

/// A number, also inside an `Option`.
pub trait Number {
    fn number(&self) -> Option<f64>;
}

impl<T: Number> Number for Option<T> {
    fn number(&self) -> Option<f64> {
        self.as_ref().and_then(Number::number)
    }
}

/// Something with a length: characters of a text, items of a list.
pub trait Length {
    fn length(&self) -> Option<usize>;
    /// What is counted, and the JSON Schema words for the least and most of it.
    const UNIT: [&'static str; 3] = ["items", "minItems", "maxItems"];
}

impl Length for String {
    const UNIT: [&'static str; 3] = ["characters", "minLength", "maxLength"];

    fn length(&self) -> Option<usize> {
        Some(self.chars().count())
    }
}

impl<T> Length for Vec<T> {
    fn length(&self) -> Option<usize> {
        Some(self.len())
    }
}

impl<K, V, S> Length for HashMap<K, V, S> {
    const UNIT: [&'static str; 3] = ["items", "minProperties", "maxProperties"];

    fn length(&self) -> Option<usize> {
        Some(self.len())
    }
}

impl<T: Length> Length for Option<T> {
    const UNIT: [&'static str; 3] = T::UNIT;

    fn length(&self) -> Option<usize> {
        self.as_ref().and_then(Length::length)
    }
}

/// `name@example.com`. Whether the address exists only a mail can tell.
pub fn is_email(raw: &str) -> bool {
    let Some((name, domain)) = raw.rsplit_once('@') else {
        return false;
    };
    let label_ok = |l: &str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_alphanumeric() || c == '-')
    };
    raw.len() <= 254
        && !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(c))
        && domain.contains('.')
        && domain.split('.').all(label_ok)
}

/// `http://` or `https://` with a host. Other kinds, such as `javascript:`, are refused.
pub fn is_url(raw: &str) -> bool {
    let has_scheme = raw.get(..8).or(raw.get(..7)).is_some_and(|s| {
        s.eq_ignore_ascii_case("https://") || s.to_lowercase().starts_with("http://")
    });
    has_scheme
        && !raw.contains(|c: char| c.is_whitespace() || c.is_control())
        && raw
            .parse::<http::Uri>()
            .is_ok_and(|uri| uri.host().is_some_and(|h| !h.is_empty()))
}

/// What `#[derive(Schema)]` calls; one function per rule keeps the generated code small.
#[doc(hidden)]
pub mod rules {
    use super::*;

    /// Report `text`, or the message the field has for itself.
    fn report(problems: &mut Problems, own: Option<&str>, text: String) {
        problems.add(own.map_or(text, str::to_string));
    }

    pub fn min_length<T: Length>(value: &T, min: usize, own: Option<&str>, p: &mut Problems) {
        if value.length().is_some_and(|n| n < min) {
            let text = match (min, T::UNIT[0]) {
                (1, "characters") => "is required".to_string(),
                (1, _) => "must have at least 1 item".to_string(),
                (_, "characters") => format!("must be at least {min} characters"),
                (_, unit) => format!("must have at least {min} {unit}"),
            };
            report(p, own, text);
        }
    }

    pub fn max_length<T: Length>(value: &T, max: usize, own: Option<&str>, p: &mut Problems) {
        if value.length().is_some_and(|n| n > max) {
            let text = match T::UNIT[0] {
                "characters" => format!("must be at most {max} characters"),
                unit => format!("must have at most {max} {unit}"),
            };
            report(p, own, text);
        }
    }

    // `!(n >= min)` and not `n < min`: "NaN" from a query string must not slip through.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    pub fn min<T: Number>(value: &T, min: f64, own: Option<&str>, p: &mut Problems) {
        if value.number().is_some_and(|n| !(n >= min)) {
            report(p, own, format!("must be at least {min}"));
        }
    }

    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    pub fn max<T: Number>(value: &T, max: f64, own: Option<&str>, p: &mut Problems) {
        if value.number().is_some_and(|n| !(n <= max)) {
            report(p, own, format!("must be at most {max}"));
        }
    }

    pub fn email<T: Text>(value: &T, own: Option<&str>, p: &mut Problems) {
        if value.text().is_some_and(|t| !is_email(t)) {
            report(p, own, "is not a valid email address".into());
        }
    }

    pub fn url<T: Text>(value: &T, own: Option<&str>, p: &mut Problems) {
        if value.text().is_some_and(|t| !is_url(t)) {
            report(p, own, "is not a valid web address".into());
        }
    }

    pub fn not_blank<T: Text>(value: &T, own: Option<&str>, p: &mut Problems) {
        if value.text().is_some_and(|t| t.trim().is_empty()) {
            report(p, own, "is required".into());
        }
    }

    pub fn one_of<T: Text>(value: &T, all: &[&str], own: Option<&str>, p: &mut Problems) {
        if value.text().is_some_and(|t| !all.contains(&t)) {
            report(p, own, format!("must be one of: {}", all.join(", ")));
        }
    }

    pub fn with<E: Into<String>>(result: Result<(), E>, own: Option<&str>, p: &mut Problems) {
        if let Err(text) = result {
            report(p, own, text.into());
        }
    }

    pub fn length_words<T: Length>() -> [&'static str; 3] {
        T::UNIT
    }

    /// Builds the schema of a struct.
    pub struct Object {
        properties: serde_json::Map<String, Value>,
        required: Vec<&'static str>,
        order: Vec<&'static str>,
        flattened: Vec<Value>,
    }

    impl Object {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self {
                properties: Default::default(),
                required: Vec::new(),
                order: Vec::new(),
                flattened: Vec::new(),
            }
        }

        pub fn field(
            &mut self,
            name: &'static str,
            required: bool,
            text: &str,
            mut schema: Value,
            extra: &[(&str, Value)],
        ) {
            if !text.is_empty() {
                schema["description"] = text.into();
            }
            for (word, value) in extra {
                schema[*word] = value.clone();
            }
            // A list of allowed values that may also be missing.
            if let Some(list) = schema.get("enum").and_then(Value::as_array)
                && schema["type"].is_array()
                && !list.contains(&Value::Null)
            {
                let mut list = list.clone();
                list.push(Value::Null);
                schema["enum"] = list.into();
            }
            if required {
                self.required.push(name);
            }
            self.order.push(name);
            self.properties.insert(name.to_string(), schema);
        }

        pub fn flatten(&mut self, schema: Value) {
            self.flattened.push(schema);
        }

        pub fn done(self, text: &str) -> Value {
            // JSON objects come out sorted by name; people like the order of the code better.
            let mut object = json!({
                "type": "object",
                "properties": self.properties,
                "x-order": self.order,
            });
            if !self.required.is_empty() {
                object["required"] = self.required.into();
            }
            if !self.flattened.is_empty() {
                let mut all = self.flattened;
                all.insert(0, object);
                object = json!({ "allOf": all });
            }
            described(object, text)
        }
    }

    pub fn described(mut schema: Value, text: &str) -> Value {
        if !text.is_empty() {
            schema["description"] = text.into();
        }
        schema
    }
}

// ---------------------------------------------------------------------------------------------
// Types everyone uses

macro_rules! plain {
    ($($ty:ty => $schema:tt),+ $(,)?) => {$(
        impl Schema for $ty {
            fn schema(_: &mut Types) -> Value {
                json!($schema)
            }
        }
    )+};
}

plain! {
    bool => { "type": "boolean" },
    String => { "type": "string" },
    char => { "type": "string", "minLength": 1, "maxLength": 1 },
    Cow<'static, str> => { "type": "string" },
    &'static str => { "type": "string" },
    uuid::Uuid => { "type": "string", "format": "uuid" },
    () => { "type": "null" },
    // Anything goes.
    Value => {},
}

macro_rules! numbers {
    ($($ty:ty => $schema:tt),+ $(,)?) => {
        plain! { $($ty => $schema),+ }
        $(impl Number for $ty {
            fn number(&self) -> Option<f64> {
                Some(*self as f64)
            }
        })+
    };
}

numbers! {
    i8 => { "type": "integer" },
    i16 => { "type": "integer" },
    i32 => { "type": "integer", "format": "int32" },
    i64 => { "type": "integer", "format": "int64" },
    isize => { "type": "integer" },
    u8 => { "type": "integer", "minimum": 0 },
    u16 => { "type": "integer", "minimum": 0 },
    u32 => { "type": "integer", "minimum": 0 },
    u64 => { "type": "integer", "minimum": 0 },
    usize => { "type": "integer", "minimum": 0 },
    f32 => { "type": "number" },
    f64 => { "type": "number" },
}

impl<T: Schema> Schema for Option<T> {
    fn schema(types: &mut Types) -> Value {
        let mut inner = T::schema(types);
        match inner.get("type").and_then(Value::as_str) {
            // `enum` lists every allowed value, so null would have to be in there too.
            Some(kind) if inner.get("enum").is_none() => {
                inner["type"] = json!([kind, "null"]);
                inner
            }
            _ => json!({ "anyOf": [inner, { "type": "null" }] }),
        }
    }

    fn check(&self, problems: &mut Problems) {
        if let Some(value) = self {
            value.check(problems);
        }
    }
}

macro_rules! lists {
    ($($ty:ident),+) => {$(
        impl<T: Schema> Schema for $ty<T> {
            fn schema(types: &mut Types) -> Value {
                json!({ "type": "array", "items": T::schema(types) })
            }

            fn check(&self, problems: &mut Problems) {
                for (i, item) in self.iter().enumerate() {
                    problems.field(i.to_string(), |p| item.check(p));
                }
            }
        }
    )+};
}

lists!(Vec, HashSet, BTreeSet);

macro_rules! maps {
    ($($ty:ident),+) => {$(
        impl<K: std::fmt::Display, V: Schema> Schema for $ty<K, V> {
            fn schema(types: &mut Types) -> Value {
                json!({ "type": "object", "additionalProperties": V::schema(types) })
            }

            fn check(&self, problems: &mut Problems) {
                for (key, value) in self {
                    problems.field(key.to_string(), |p| value.check(p));
                }
            }
        }
    )+};
}

maps!(HashMap, BTreeMap);

macro_rules! pointers {
    ($($ty:ident),+) => {$(
        impl<T: Schema> Schema for $ty<T> {
            fn schema(types: &mut Types) -> Value {
                T::schema(types)
            }

            fn check(&self, problems: &mut Problems) {
                T::check(self, problems);
            }
        }
    )+};
}

pointers!(Box, Arc);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_and_urls() {
        for good in ["a@b.be", "nora.b+tag@mail.example.com", "josé@exämple.be"] {
            assert!(is_email(good), "{good}");
        }
        for bad in [
            "", "a", "a@b", "@b.be", "a@b..be", "a b@c.be", ".a@b.be", "a@-b.be", "a@b.be\n",
        ] {
            assert!(!is_email(bad), "{bad:?}");
        }
        for good in [
            "https://example.com",
            "http://localhost:3000/a?b=c",
            "HTTPS://example.com/é",
        ] {
            assert!(is_url(good), "{good}");
        }
        for bad in [
            "",
            "http://",
            "example.com",
            "javascript:alert(1)",
            "https://a b.be",
            "ftp://a.be",
        ] {
            assert!(!is_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn names() {
        assert_eq!(short_name("app::Task"), "Task");
        assert_eq!(
            short_name("app::Page<alloc::vec::Vec<app::Task>>"),
            "PageVecTask"
        );
        assert_eq!(short_name("app::Page<i64>"), "PageI64");
    }
}
