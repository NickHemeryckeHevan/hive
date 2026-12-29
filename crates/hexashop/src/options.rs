//! What someone can choose with a product, written as text in the panel:
//!
//! ```text
//! Size: Small, Medium +0.50, Large +1.50
//! Sauce?: Ketchup +1.00, Mayonnaise +1.00
//! Extra*: Onions +0.50, Cheese +1.00
//! ```

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use crate::money;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Group {
    pub name: String,
    pub pick: Pick,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Pick {
    /// `Size:` exactly one.
    One,
    /// `Sauce?:` one or none.
    Maybe,
    /// `Extra*:` as many as you like, each once.
    Many,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Choice {
    pub name: String,
    /// In cents, on top of the price of the product.
    pub more: i64,
}

/// What a visitor chose: `{"Size": ["Large"]}`.
pub(crate) type Chosen = BTreeMap<String, Vec<String>>;

pub(crate) fn read(text: &str) -> Result<Vec<Group>, String> {
    let mut groups = Vec::new();
    let mut names = HashSet::new();
    for (at, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let wrong = |why: &str| format!("Options, line {}: {why}", at + 1);
        let (name, choices) = line
            .split_once(':')
            .ok_or_else(|| wrong("write it as “Size: Small, Large +1.50”."))?;
        let name = name.trim();
        let (name, pick) = match (name.strip_suffix('?'), name.strip_suffix('*')) {
            (Some(name), _) => (name.trim(), Pick::Maybe),
            (_, Some(name)) => (name.trim(), Pick::Many),
            _ => (name, Pick::One),
        };
        if name.is_empty() || !names.insert(name.to_string()) {
            return Err(wrong("every line needs a name of its own."));
        }
        let mut seen = HashSet::new();
        let mut all = Vec::new();
        for choice in choices.split(',') {
            let (text, more) = match choice.rsplit_once('+') {
                Some((text, more)) => {
                    let more = more.trim().parse().ok();
                    let more = more.and_then(|more: f64| money::cents(more, "").ok());
                    let more =
                        more.ok_or_else(|| wrong("after a + comes an amount, such as +1.50."))?;
                    (text.trim(), more)
                }
                None => (choice.trim(), 0),
            };
            if text.is_empty() || !seen.insert(text) {
                return Err(wrong("every choice needs a name of its own."));
            }
            all.push(Choice {
                name: text.to_string(),
                more,
            });
        }
        groups.push(Group {
            name: name.to_string(),
            pick,
            choices: all,
        });
    }
    Ok(groups)
}

/// Check what someone chose. Gives the choices in the order of the product, and what they cost.
pub(crate) fn choose(groups: &[Group], chosen: &Chosen) -> Option<(Vec<String>, i64)> {
    if chosen
        .keys()
        .any(|name| !groups.iter().any(|g| g.name == *name))
    {
        return None;
    }
    let (mut names, mut more) = (Vec::new(), 0);
    for group in groups {
        let picked = chosen.get(&group.name).map(Vec::as_slice).unwrap_or(&[]);
        let fits = match group.pick {
            Pick::One => picked.len() == 1,
            Pick::Maybe => picked.len() <= 1,
            Pick::Many => picked.iter().collect::<HashSet<_>>().len() == picked.len(),
        };
        let found: Vec<&Choice> = group
            .choices
            .iter()
            .filter(|c| picked.contains(&c.name))
            .collect();
        if !fits || found.len() != picked.len() {
            return None;
        }
        for choice in found {
            names.push(choice.name.clone());
            more += choice.more;
        }
    }
    Some((names, more))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str =
        "Size: Small, Large +1.50\n\nSauce? : Ketchup +1\nExtra*: Onions +0.50, Cheese";

    fn pick(all: &[(&str, &[&str])]) -> Option<(Vec<String>, i64)> {
        let chosen = all.iter().map(|(name, picked)| {
            let picked = picked.iter().map(|p| p.to_string()).collect();
            (name.to_string(), picked)
        });
        choose(&read(TEXT).unwrap(), &chosen.collect())
    }

    #[test]
    fn choosing() {
        let groups = read(TEXT).unwrap();
        assert_eq!(groups[1].name, "Sauce");
        assert_eq!(groups[1].pick, Pick::Maybe);

        assert_eq!(
            pick(&[("Size", &["Small"])]),
            Some((vec!["Small".into()], 0))
        );
        let all = pick(&[
            ("Extra", &["Cheese", "Onions"]),
            ("Size", &["Large"]),
            ("Sauce", &["Ketchup"]),
        ]);
        let names = ["Large", "Ketchup", "Onions", "Cheese"].map(String::from);
        assert_eq!(all, Some((names.to_vec(), 300)));

        assert_eq!(pick(&[]), None, "a size is needed");
        assert_eq!(pick(&[("Size", &["Small", "Large"])]), None);
        assert_eq!(pick(&[("Size", &["Huge"])]), None);
        assert_eq!(pick(&[("Size", &["Small"]), ("Colour", &[])]), None);
        let twice: &[&str] = &["Onions", "Onions"];
        assert_eq!(pick(&[("Size", &["Small"]), ("Extra", twice)]), None);
    }

    #[test]
    fn what_can_not_be_read() {
        for (text, why) in [
            ("Size", "line 1: write it as"),
            ("\nSize: a, a", "line 2: every choice"),
            ("Size: a,", "line 1: every choice"),
            (": a", "line 1: every line"),
            ("Size: a\nSize?: b", "line 2: every line"),
            ("Size: a +x", "line 1: after a +"),
            ("Size: a +-1", "line 1: after a +"),
        ] {
            let problem = read(text).unwrap_err();
            assert!(problem.contains(why), "{text}: {problem}");
        }
        assert_eq!(read(" \n").unwrap(), []);
    }
}
