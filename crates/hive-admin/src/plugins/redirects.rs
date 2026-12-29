use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hive_core::{HeaderValue, HttpError, Method, Response, StatusCode, header, request};
use percent_encoding::percent_decode_str;

use crate::plugin::{Ctx, Plugin, PluginInfo, Setting, Settings, Wrong};

const PERMANENT: &str = "Permanent (301)";
const TEMPORARY: &str = "Temporary (302)";
/// Longer chains are a mistake.
const MOST_STEPS: usize = 10;

type Rules = HashMap<String, String>;

/// Sends visitors of an old address to a new one.
#[derive(Default)]
pub struct Redirects {
    /// The list as it was typed, and what it means, so it isn't read again for every visitor.
    read: Mutex<Option<(String, Arc<Rules>)>>,
}

impl Redirects {
    pub fn new() -> Self {
        Self::default()
    }

    fn rules(&self, list: &str) -> Arc<Rules> {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        match &*read {
            Some((text, rules)) if text == list => Arc::clone(rules),
            _ => {
                let rules = Arc::new(parse(list).unwrap_or_default());
                *read = Some((list.to_string(), Arc::clone(&rules)));
                rules
            }
        }
    }
}

impl Plugin for Redirects {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("redirects", "Redirects")
            .about("Sends visitors of an old address to a new one.")
            .group("Site")
            .icon("arrow")
            .setting(
                Setting::long("list", "Addresses")
                    .required()
                    .help("One per line, from -> to. For example: /old-page -> /new-page"),
            )
            .setting(
                Setting::choice("kind", "Kind", [PERMANENT, TEMPORARY])
                    .help("Browsers and search engines remember a permanent one."),
            )
    }

    fn check(&self, settings: &Settings) -> Result<(), Wrong> {
        let read = parse(settings.get("list"));
        read.map(drop).map_err(|problem| Wrong::at("list", problem))
    }

    async fn on_request(&self, settings: &Ctx) -> Result<Option<Response>, HttpError> {
        let req = request();
        if !matches!(req.method, Method::GET | Method::HEAD) {
            return Ok(None);
        }
        let rules = self.rules(settings.get("list"));
        let Some(to) = rules.get(&path_key(req.path())) else {
            return Ok(None);
        };
        // `/old?page=2` keeps its `?page=2`, unless the new address has its own.
        let to = match req.uri.query() {
            Some(query) if !to.contains(['?', '#']) => format!("{to}?{query}"),
            _ => to.clone(),
        };
        let status = match settings.get("kind") {
            TEMPORARY => StatusCode::FOUND,
            _ => StatusCode::MOVED_PERMANENTLY,
        };
        Ok(Some(Response::empty(status).header(header::LOCATION, to)))
    }
}

/// `/Old%20page/` and `/Old page` are the same address.
fn path_key(path: &str) -> String {
    let path = percent_decode_str(path).decode_utf8_lossy();
    match path.trim_end_matches('/') {
        "" => "/".to_string(),
        path => path.to_string(),
    }
}

fn parse(list: &str) -> Result<Rules, String> {
    let mut rules = Rules::new();
    for (at, line) in list.lines().enumerate() {
        let (line, at) = (line.trim(), at + 1);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (from, to) = ["->", "→"]
            .iter()
            .find_map(|arrow| line.split_once(arrow))
            .map(|(from, to)| (from.trim(), to.trim()))
            .ok_or_else(|| format!("Line {at}: write it as /old -> /new."))?;
        if !from.starts_with('/') || from.contains(['?', '#']) {
            return Err(format!(
                "Line {at}: the old address starts with / and has no ? or #."
            ));
        }
        let on_this_site = to.starts_with('/') && !to.starts_with("//");
        let elsewhere = to.starts_with("https://") || to.starts_with("http://");
        let fits = !to.contains([' ', '\\']) && to.is_ascii() && HeaderValue::from_str(to).is_ok();
        if !(on_this_site || elsewhere) || !fits {
            return Err(format!(
                "Line {at}: the new address starts with / or https:// and has no spaces."
            ));
        }
        if rules.insert(path_key(from), to.to_string()).is_some() {
            return Err(format!("Line {at}: {from} is in the list twice."));
        }
    }
    for from in rules.keys() {
        let mut at = from.clone();
        for step in 0.. {
            let Some(to) = rules.get(&at) else { break };
            if step == MOST_STEPS {
                return Err(format!("{from} leads around in a circle."));
            }
            at = path_key(to.split(['?', '#']).next().unwrap_or_default());
        }
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists() {
        let rules =
            parse("/a -> /b\n\n# old shop\n/Old%20page/ → https://example.com/x?y=1").unwrap();
        assert_eq!(rules[&path_key("/a/")], "/b");
        assert_eq!(rules["/Old page"], "https://example.com/x?y=1");
        for (list, problem) in [
            ("/a /b", "Line 1: write it"),
            ("/ok -> /x\na -> /b", "Line 2: the old"),
            ("/a -> //evil.example", "Line 1: the new"),
            ("/a -> javascript:alert(1)", "Line 1: the new"),
            ("/a -> /b\n/a/ -> /c", "Line 2: /a/ is in the list twice"),
            ("/a -> /b\n/b -> /a", "in a circle"),
            ("/a -> /a", "in a circle"),
        ] {
            let found = parse(list).unwrap_err();
            assert!(found.contains(problem), "{list}: {found}");
        }
    }
}
