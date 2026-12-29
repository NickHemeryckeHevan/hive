//! The cells of the first screen: one for every screen of the panel.

use std::collections::BTreeMap;

use serde::Serialize;

/// The icons a cell can have; the fronts read the same file.
const ICONS: &str = include_str!("../web/core/icons.json");
/// More have no place in `web/core/cells.css`.
pub(crate) const MOST_CELLS: usize = 127;
/// How many tones the stylesheet has for groups.
const TONES: usize = 5;

/// Name of an icon → its SVG path.
pub(crate) fn icons() -> BTreeMap<String, String> {
    serde_json::from_str(ICONS).unwrap_or_default()
}

/// A cell (and menu item) of your own, next to the models and plugins.
///
/// With [`url`](Self::url) it leads to a page of your app. Without, it opens the screen that your
/// frontend registered under this key; that needs [`Front::App`](crate::Front::App).
#[derive(Debug, Clone)]
pub struct Cell {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) icon: String,
    pub(crate) group: String,
    pub(crate) url: Option<String>,
}

impl Cell {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            icon: "star".to_string(),
            group: String::new(),
            url: None,
        }
    }

    /// One of the names in `web/core/icons.json`.
    pub fn icon(mut self, name: impl Into<String>) -> Self {
        self.icon = name.into();
        self
    }

    /// Cells of one group stand together and have one colour.
    pub fn group(mut self, name: impl Into<String>) -> Self {
        self.group = name.into();
        self
    }

    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CellKind {
    Model,
    Plugin,
    Own,
    Account,
    Store,
}

/// A cell as it is drawn now.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CellView {
    pub key: String,
    pub kind: CellKind,
    pub label: String,
    pub url: String,
    pub icon: String,
    pub group: String,
    /// 1 to 5; 0 for the account and the store.
    pub tone: usize,
    /// How much waits, if anything.
    pub waiting: Option<usize>,
    /// It could not be counted.
    pub problem: bool,
}

/// Put groups together, in the order in which they first appear, and give each a tone.
pub(crate) fn in_groups(cells: Vec<CellView>) -> Vec<CellView> {
    let mut groups: Vec<String> = Vec::new();
    for cell in &cells {
        if !groups.contains(&cell.group) {
            groups.push(cell.group.clone());
        }
    }
    let mut cells: Vec<(usize, CellView)> = cells
        .into_iter()
        .map(|mut cell| {
            let group = groups.iter().position(|g| *g == cell.group).unwrap_or(0);
            cell.tone = group % TONES + 1;
            (group, cell)
        })
        .collect();
    cells.sort_by_key(|(group, _)| *group);
    cells.into_iter().map(|(_, cell)| cell).collect()
}

/// How many rings there are around the middle cell: 1 + 6 + 12 + 18… cells.
pub(crate) fn rings_for(cells: usize) -> usize {
    (1..)
        .find(|r| 1 + 3 * r * (r + 1) >= cells)
        .unwrap_or_default()
}

/// How many rows of 3, 2, 3, 2… a phone shows.
pub(crate) fn rows_for(cells: usize) -> usize {
    let last = cells.max(1) - 1;
    last / 5 * 2 + if last % 5 > 2 { 2 } else { 1 }
}

/// An icon that fits the name of a model, for models that don't choose one.
pub(crate) fn guess_icon(plural: &str) -> &'static str {
    const KNOWN: &[(&str, &[&str])] = &[
        (
            "people",
            &[
                "user", "people", "person", "customer", "member", "contact", "guest",
            ],
        ),
        ("cart", &["order", "cart", "purchase", "sale"]),
        (
            "money",
            &["invoice", "payment", "price", "coupon", "expense"],
        ),
        ("mail", &["mail", "newsletter", "subscri"]),
        (
            "message",
            &["message", "comment", "review", "question", "ticket"],
        ),
        (
            "calendar",
            &["event", "date", "appointment", "booking", "reservation"],
        ),
        ("clock", &["log", "history", "job", "run"]),
        ("image", &["image", "photo", "picture", "media", "video"]),
        (
            "file",
            &["article", "post", "page", "document", "file", "note"],
        ),
        ("box", &["product", "item", "stock", "package"]),
        ("tag", &["tag", "categor", "label", "topic"]),
        ("map", &["place", "location", "address", "shop", "store"]),
        ("truck", &["deliver", "shipment", "supplier"]),
        ("check", &["task", "todo"]),
        ("gear", &["setting", "option", "config"]),
    ];
    let name = plural.to_lowercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    KNOWN
        .iter()
        .find(|(_, starts)| {
            let mut words = words.iter();
            words.any(|word| starts.iter().any(|start| word.starts_with(start)))
        })
        .map_or("list", |(icon, _)| *icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_and_rows() {
        let rings: Vec<usize> = [1, 2, 7, 8, 19, 20, 37, 38, 127].map(rings_for).to_vec();
        assert_eq!(rings, [1, 1, 1, 2, 2, 3, 3, 4, 6]);
        let rows: Vec<usize> = [1, 3, 4, 5, 6, 8, 9, 10, 11].map(rows_for).to_vec();
        assert_eq!(rows, [1, 1, 2, 2, 3, 3, 4, 4, 5]);
    }

    #[test]
    fn icons_exist() {
        let icons = icons();
        assert!(icons.len() > 20, "icons.json can't be read");
        for name in ["Orders", "People", "Log entries", "Things", "Categories"] {
            assert!(icons.contains_key(guess_icon(name)), "{name}");
        }
        assert_eq!(guess_icon("Log entries"), "clock");
        assert_eq!(guess_icon("Things"), "list");
    }
}
