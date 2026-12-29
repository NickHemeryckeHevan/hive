//! How a form looks: what is in it, in which order, and the styling of each part.
//!
//! The browser draws it (`web/form.ts`). Here is only checked what people of the panel saved, for
//! it ends up in the pages of the site.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::questions::{Kind, Question};

const MOST_BLOCKS: usize = 150;
const MOST_CSS: usize = 20_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Design {
    /// In the order of the form. Empty is every question and then a button.
    pub blocks: Vec<Block>,
    /// By part, and then by what of it: `button` → `fill` → `#1f6b5c`.
    pub style: BTreeMap<String, BTreeMap<String, Value>>,
    /// Only works inside the form.
    pub css: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum What {
    Field,
    Title,
    Text,
    Line,
    Button,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Width {
    Full,
    Half,
    Third,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Block {
    pub kind: What,
    /// Of the question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<Width>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
}

/// What can be set of a part.
enum Set {
    Color,
    /// In pixels.
    Size(u32, u32),
    One(&'static [&'static str]),
}

const WEIGHT: Set = Set::One(&["400", "600", "700"]);
const ALIGN: Set = Set::One(&["start", "center", "end"]);
const SHADOW: Set = Set::One(&["0 1px 3px #0003", "0 8px 24px #0002"]);

fn set_of(part: &str, what: &str) -> Option<Set> {
    Some(match (part, what) {
        ("box" | "title" | "text" | "label" | "input" | "button" | "problem", "color") => {
            Set::Color
        }
        ("box" | "input" | "button", "fill" | "line") => Set::Color,
        ("box" | "input" | "button", "border") => Set::Size(0, 10),
        ("box" | "input" | "button", "round") => Set::Size(0, 60),
        ("box" | "input" | "button", "pad") => Set::Size(0, 60),
        ("box" | "title" | "text" | "label" | "input" | "button", "size") => Set::Size(10, 60),
        ("title" | "text" | "label" | "button", "weight") => WEIGHT,
        ("title" | "text", "align") => ALIGN,
        ("box" | "button", "shadow") => SHADOW,
        ("box", "gap") => Set::Size(0, 60),
        ("box", "width") => Set::Size(200, 1200),
        ("input", "sides") => Set::One(&["0 0 2px"]),
        ("button", "width") => Set::One(&["100%"]),
        _ => return None,
    })
}

/// `#1f6b5c`, or a colour of the site itself: `var(--brand)`.
fn is_color(text: &str) -> bool {
    if let Some(hex) = text.strip_prefix('#') {
        return [3, 6, 8].contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    let name = text
        .strip_prefix("var(--")
        .and_then(|t| t.strip_suffix(')'));
    let fits = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    name.is_some_and(|name| !name.is_empty() && name.len() <= 60 && name.chars().all(fits))
}

fn looks(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Number => &["box", "counter", "slider", "stars"],
        Kind::Choice => &["list", "buttons", "cards", "dots"],
        Kind::Several => &["ticks", "buttons", "cards"],
        Kind::Yes => &["tick", "switch"],
        _ => &["box"],
    }
}

/// The CSS goes between brackets of ours, so it may not close those. It may not load anything
/// either: that would tell another server who looks at the form.
fn check_css(css: &str) -> Result<(), String> {
    if css.len() > MOST_CSS {
        return Err("The CSS is too long.".to_string());
    }
    if css.contains('\\') || css.contains("/*") {
        return Err("Leave comments and \\ out of the CSS.".to_string());
    }
    let small = css.to_ascii_lowercase();
    for no in ["url(", "@import", "image-set(", "src("] {
        if small.contains(no) {
            return Err(format!("The CSS can't load anything, so without {no}"));
        }
    }
    let (mut open, mut quote) = (Vec::new(), None);
    for c in css.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), '\n') => return Err("A quote in the CSS is not closed.".to_string()),
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '{') => open.push('}'),
            (None, '(') => open.push(')'),
            (None, '[') => open.push(']'),
            (None, '}' | ')' | ']') if open.pop() != Some(c) => {
                return Err(format!("There is a {c} too many in the CSS."));
            }
            _ => {}
        }
    }
    match (open.pop(), quote) {
        (None, None) => Ok(()),
        (Some(c), _) => Err(format!("A {c} is missing in the CSS.")),
        _ => Err("A quote in the CSS is not closed.".to_string()),
    }
}

impl Design {
    /// Why it can't be like this, if so.
    pub fn check(&self, questions: &[Question]) -> Result<(), String> {
        if self.blocks.len() > MOST_BLOCKS {
            return Err(format!("A form has at most {MOST_BLOCKS} parts."));
        }
        let mut seen = Vec::new();
        for block in &self.blocks {
            let texts = [&block.text, &block.hint];
            if texts
                .iter()
                .any(|t| t.as_ref().is_some_and(|t| t.chars().count() > 2_000))
            {
                return Err("A text is too long.".to_string());
            }
            let numbers = [block.min, block.max, block.step];
            if numbers.iter().flatten().any(|n| !n.is_finite())
                || block.step.is_some_and(|n| n <= 0.0)
            {
                return Err("A step must be more than 0.".to_string());
            }
            if let (Some(min), Some(max)) = (block.min, block.max)
                && min >= max
            {
                return Err("The highest number must be more than the lowest.".to_string());
            }
            if block.kind != What::Field {
                continue;
            }
            let name = block.name.as_deref().unwrap_or_default();
            if seen.contains(&name) {
                return Err(format!("“{name}” is there twice."));
            }
            seen.push(name);
            // A question that was taken out of the form since is not drawn.
            let Some(question) = questions.iter().find(|q| q.name == name) else {
                continue;
            };
            if let Some(look) = &block.look
                && !looks(question.kind).contains(&look.as_str())
            {
                return Err(format!("“{}” can't look like {look}.", question.label));
            }
        }
        if !self.blocks.is_empty() && !self.blocks.iter().any(|b| b.kind == What::Button) {
            return Err("A form needs a button.".to_string());
        }
        for (part, all) in &self.style {
            for (what, value) in all {
                let fits = match (set_of(part, what), value) {
                    (Some(Set::Color), Value::String(text)) => is_color(text),
                    (Some(Set::Size(min, max)), Value::Number(n)) => n
                        .as_f64()
                        .is_some_and(|n| (f64::from(min)..=f64::from(max)).contains(&n)),
                    (Some(Set::One(words)), Value::String(text)) => words.contains(&text.as_str()),
                    _ => false,
                };
                if !fits {
                    return Err(format!("“{part} {what}” can't be {value}."));
                }
            }
        }
        check_css(&self.css)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::forms::questions::read;

    fn check(design: Value) -> Result<(), String> {
        let asked = read("Your name\nHow was it (number)\nTopic (choice): A, B").unwrap();
        let design: Design = serde_json::from_value(design).map_err(|e| e.to_string())?;
        design.check(&asked)
    }

    #[test]
    fn a_good_design() {
        check(json!({})).unwrap();
        let blocks = json!([
            { "kind": "title", "text": "Hello <b>" },
            { "kind": "field", "name": "your-name", "width": "half", "hint": "Rosa" },
            { "kind": "field", "name": "how-was-it", "look": "stars", "max": 5 },
            { "kind": "field", "name": "gone-since", "look": "whatever" },
            { "kind": "line" },
            { "kind": "button", "text": "Go" },
        ]);
        let style = json!({
            "button": { "fill": "#1f6b5c", "color": "var(--brand-ink)", "round": 20, "width": "100%" },
            "input": { "sides": "0 0 2px", "border": 0 },
        });
        let css = "& .form-button:hover { color: red }\n.form-title::after { content: \"}\" }";
        check(json!({ "blocks": blocks, "style": style, "css": css })).unwrap();
    }

    #[test]
    fn what_a_design_can_not_be() {
        let button = json!({ "kind": "button" });
        for (blocks, why) in [
            (json!([{ "kind": "title" }]), "needs a button"),
            (json!([{ "kind": "script" }, button]), "unknown variant"),
            (
                json!([{ "kind": "text", "html": "x" }, button]),
                "unknown field",
            ),
            (
                json!([{ "kind": "field", "name": "topic", "look": "stars" }, button]),
                "can't look like",
            ),
            (
                json!([{ "kind": "field", "name": "a" }, { "kind": "field", "name": "a" }, button]),
                "twice",
            ),
            (
                json!([{ "kind": "field", "name": "a", "min": 5, "max": 5 }, button]),
                "highest",
            ),
            (
                json!([{ "kind": "field", "name": "a", "step": 0 }, button]),
                "more than 0",
            ),
        ] {
            let said = check(json!({ "blocks": blocks })).unwrap_err();
            assert!(said.contains(why), "{why}: {said}");
        }
        for (part, what, value) in [
            ("button", "fill", json!("red; background: url(//a.example)")),
            ("button", "fill", json!("var(--a);x")),
            ("button", "round", json!("20px")),
            ("button", "round", json!(900)),
            ("button", "content", json!("#fff")),
            ("body", "fill", json!("#fff")),
        ] {
            assert!(
                check(json!({ "style": { part: { what: value } } })).is_err(),
                "{part} {what}"
            );
        }
        for css in [
            "} body { display: none",
            "a { color: red",
            "a { background: URL(//a.example) }",
            "@import '//a.example'",
            "a { content: \"}",
            "a { color: red } /* } */",
            "a { b: u\\72l(x) }",
            "a[b { ]}",
        ] {
            assert!(check(json!({ "css": css })).is_err(), "{css}");
        }
    }
}
