//! What the panel knows about a model, and turning values into text and back.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// An item as the panel handles it: its JSON form.
pub(crate) type Item = Map<String, Value>;

/// A struct the admin panel can show. Use `#[derive(AdminModel)]`.
pub trait AdminModel: Serialize + DeserializeOwned + Send + Sync + 'static {
    fn meta() -> ModelMeta;

    /// How the cell of this model looks on the first screen.
    fn look() -> Look {
        Look::default()
    }
}

/// The cell of a model: `#[admin(icon = "cart", group = "Shop", waiting("status", "new"))]`.
#[derive(Debug, Clone, Default)]
pub struct Look {
    pub(crate) icon: Option<String>,
    pub(crate) group: Option<String>,
    pub(crate) waiting: Option<(String, String)>,
    pub(crate) no_add: bool,
}

impl Look {
    /// One of the names in `web/core/icons.json`.
    pub fn icon(mut self, name: impl Into<String>) -> Self {
        self.icon = Some(name.into());
        self
    }

    /// Cells of one group stand together and have one colour.
    pub fn group(mut self, name: impl Into<String>) -> Self {
        self.group = Some(name.into());
        self
    }

    /// Items with this value in this field wait for someone; the cell shows how many.
    pub fn waiting(mut self, field: impl Into<String>, value: impl Into<String>) -> Self {
        self.waiting = Some((field.into(), value.into()));
        self
    }

    /// Items come from somewhere else, such as orders from the site: people can change and delete
    /// them here, but not add one.
    pub fn no_add(mut self) -> Self {
        self.no_add = true;
        self
    }
}

/// Description of a model, made by `#[derive(AdminModel)]`.
#[derive(Debug, Clone, Serialize)]
pub struct ModelMeta {
    pub name: String,
    pub plural: String,
    /// Can be looked at, but not added, changed or deleted.
    pub readonly: bool,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Field {
    /// Name in the struct.
    pub name: String,
    /// Name in JSON (they differ with `#[serde(rename)]`).
    pub key: String,
    pub label: String,
    pub help: String,
    pub kind: Kind,
    pub id: bool,
    /// The id is typed in by people when adding an item.
    pub manual: bool,
    /// This field names the item in headings.
    pub title: bool,
    pub optional: bool,
    /// The field is an `Option`: empty means `None`.
    pub nullable: bool,
    pub readonly: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Kind {
    Text,
    LongText,
    Integer,
    Float,
    Bool,
    Date,
    DateTime,
    Choice(Vec<String>),
    /// Anything else: shown and edited as JSON.
    Other,
}

impl ModelMeta {
    pub fn id(&self) -> &Field {
        // The derive checks that there is one.
        self.fields.iter().find(|f| f.id).unwrap_or(&self.fields[0])
    }

    /// The fields the panel shows.
    pub fn shown(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().filter(|f| !f.hidden)
    }

    /// `"Order lines"` → `"order-lines"`, for the address.
    pub(crate) fn slug(&self) -> String {
        let parts: Vec<String> = self
            .plural
            .split(|c: char| !c.is_alphanumeric())
            .filter(|p| !p.is_empty())
            .map(str::to_lowercase)
            .collect();
        parts.join("-")
    }

    pub(crate) fn id_of(&self, item: &Item) -> String {
        item.get(&self.id().key).map(text_of).unwrap_or_default()
    }

    /// The field that names an item: the one marked `title`, else the first text field.
    pub(crate) fn title_field(&self) -> Option<&Field> {
        self.shown()
            .find(|f| f.title)
            .or_else(|| self.shown().find(|f| !f.id && matches!(f.kind, Kind::Text)))
    }

    /// What to call an item: the value of its title field, else its id.
    pub(crate) fn title_of(&self, item: &Item) -> String {
        self.title_field()
            .and_then(|f| item.get(&f.key))
            .map(text_of)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| format!("{} {}", self.name, self.id_of(item)))
    }
}

impl Field {
    /// Whether the form lets people fill this in. `new`: an item is being added.
    pub(crate) fn editable(&self, new: bool) -> bool {
        !self.hidden && !self.readonly && (!self.id || (self.manual && new))
    }

    /// The text of a value as it stands in a form input.
    pub(crate) fn input_text(&self, value: Option<&Value>) -> String {
        match (&self.kind, value) {
            (_, None | Some(Value::Null)) => String::new(),
            // `<input type="datetime-local">` takes no fractions of a second.
            (Kind::DateTime, Some(Value::String(s))) => s.chars().take(19).collect(),
            (_, Some(value)) => text_of(value),
        }
    }

    /// Read what someone filled in. `before` is the value the form was made from.
    pub(crate) fn parse(
        &self,
        input: Option<&str>,
        before: Option<&Value>,
    ) -> Result<Value, String> {
        if self.kind == Kind::Bool && !self.nullable {
            return Ok(Value::Bool(input.is_some())); // an unticked box sends nothing
        }
        let raw = input.unwrap_or_default().replace("\r\n", "\n");
        // Untouched fields keep their exact value, also what an input can't show.
        if let Some(before) = before
            && self.input_text(Some(before)).replace("\r\n", "\n") == raw
        {
            return Ok(before.clone());
        }
        let is_text = matches!(self.kind, Kind::Text | Kind::LongText);
        let raw = if is_text { raw.as_str() } else { raw.trim() };

        if raw.trim().is_empty() {
            return match (self.nullable, self.optional) {
                (true, _) => Ok(Value::Null),
                (_, true) if is_text => Ok(Value::String(raw.to_string())),
                (_, true) if matches!(self.kind, Kind::Choice(_) | Kind::Other) => {
                    Ok(Value::String(String::new()))
                }
                _ => Err("Fill this in.".to_string()),
            };
        }
        match &self.kind {
            Kind::Text | Kind::LongText | Kind::Date => Ok(raw.into()),
            Kind::DateTime if raw.len() == 16 => Ok(format!("{raw}:00").into()),
            Kind::DateTime => Ok(raw.into()),
            Kind::Integer => raw
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| raw.parse::<u64>().map(Value::from))
                .map_err(|_| "Enter a whole number.".to_string()),
            Kind::Float => raw
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .ok_or_else(|| "Enter a number.".to_string()),
            Kind::Bool => match raw {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                _ => Err("Choose yes or no.".to_string()),
            },
            Kind::Choice(choices) => match choices.iter().any(|c| c == raw) {
                true => Ok(raw.into()),
                false => Err("Choose one of the options.".to_string()),
            },
            Kind::Other => match before {
                Some(Value::String(_)) => Ok(raw.into()),
                _ => Ok(serde_json::from_str(raw).unwrap_or_else(|_| raw.into())),
            },
        }
    }
}

/// A value as people read it.
pub(crate) fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string_pretty(value).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn field(kind: Kind) -> Field {
        Field {
            name: "f".into(),
            key: "f".into(),
            label: "F".into(),
            help: String::new(),
            kind,
            id: false,
            manual: false,
            title: false,
            optional: false,
            nullable: false,
            readonly: false,
            hidden: false,
        }
    }

    #[test]
    fn parsing() {
        let int = field(Kind::Integer);
        assert_eq!(int.parse(Some(" 12 "), None), Ok(json!(12)));
        assert_eq!(
            int.parse(Some(&u64::MAX.to_string()), None),
            Ok(json!(u64::MAX))
        );
        assert!(int.parse(Some("1.5"), None).is_err());
        assert!(int.parse(Some(""), None).is_err());
        assert_eq!(field(Kind::Float).parse(Some("1,5"), None), Ok(json!(1.5)));
        assert!(field(Kind::Float).parse(Some("inf"), None).is_err());
        assert_eq!(field(Kind::Bool).parse(None, None), Ok(json!(false)));
        assert_eq!(field(Kind::Bool).parse(Some("on"), None), Ok(json!(true)));
        let choice = field(Kind::Choice(vec!["a".into()]));
        assert!(choice.parse(Some("b"), None).is_err());
        assert_eq!(field(Kind::Text).parse(Some("007"), None), Ok(json!("007")));

        let mut maybe = field(Kind::Text);
        maybe.nullable = true;
        maybe.optional = true;
        assert_eq!(maybe.parse(Some(""), None), Ok(Value::Null));

        let other = field(Kind::Other);
        assert_eq!(other.parse(Some("[1, 2]"), None), Ok(json!([1, 2])));
        assert_eq!(other.parse(Some("12"), Some(&json!("x"))), Ok(json!("12")));
    }

    #[test]
    fn untouched_values_stay_exact() {
        let when = json!("2026-12-18T10:00:00.123456");
        let f = field(Kind::DateTime);
        assert_eq!(f.input_text(Some(&when)), "2026-12-18T10:00:00");
        assert_eq!(f.parse(Some("2026-12-18T10:00:00"), Some(&when)), Ok(when));
        assert_eq!(
            f.parse(Some("2026-12-18T11:00"), None),
            Ok(json!("2026-12-18T11:00:00"))
        );
    }
}
