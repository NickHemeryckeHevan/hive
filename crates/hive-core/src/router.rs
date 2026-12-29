use std::any::TypeId;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use http::Method;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use uuid::Uuid;

use crate::error::{HiveError, HttpError};
use crate::handler::ErasedHandler;

/// What `url_for` escapes in a URL part: all but the characters that are safe everywhere.
const URL_PART: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Built-in Flask-style URL parameter converters. When several rules fit a URL, the most
/// specific one wins: fixed text, then the converters in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConverterKind {
    Int,
    Uint,
    Float,
    Uuid,
    String,
    Path,
}

impl ConverterKind {
    pub fn parse_name(name: &str) -> Result<Self, HiveError> {
        match name {
            "string" | "str" => Ok(Self::String),
            "int" => Ok(Self::Int),
            "uint" => Ok(Self::Uint),
            "float" => Ok(Self::Float),
            "uuid" => Ok(Self::Uuid),
            "path" => Ok(Self::Path),
            other => Err(HiveError::Route(format!("unknown URL converter '{other}'"))),
        }
    }

    pub fn validate(&self, raw: &str) -> bool {
        match self {
            Self::String => !raw.is_empty() && !raw.contains('/'),
            Self::Int => raw.parse::<i64>().is_ok(),
            Self::Uint => raw.parse::<u64>().is_ok(),
            Self::Float => raw.parse::<f64>().map(|v| v.is_finite()).unwrap_or(false),
            Self::Uuid => Uuid::parse_str(raw).is_ok(),
            Self::Path => !raw.is_empty() && !raw.starts_with('/'),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Literal(String),
    Param {
        name: String,
        converter: ConverterKind,
    },
}

/// Parsed Flask-style route pattern (e.g. `/users/<int:id>/files/<path:rest>`).
#[derive(Debug, Clone)]
pub struct RoutePattern {
    pub raw: String,
    /// Parts between the slashes. A rule ending in `/` ends with an empty literal.
    pub segments: Vec<Segment>,
}

impl RoutePattern {
    pub fn parse(raw: &str) -> Result<Self, HiveError> {
        let Some(rest) = raw.strip_prefix('/') else {
            return Err(HiveError::Route(format!(
                "route rule '{raw}' must start with '/'"
            )));
        };

        let mut segments = Vec::new();
        let mut seen_names = HashSet::new();
        let mut has_path = false;

        for part in rest.split('/') {
            let Some(inner) = part.strip_prefix('<').and_then(|p| p.strip_suffix('>')) else {
                if part.contains(['<', '>']) {
                    return Err(HiveError::Route(format!(
                        "in route '{raw}', `<...>` must fill the whole part between two slashes"
                    )));
                }
                segments.push(Segment::Literal(part.to_string()));
                continue;
            };
            let (converter, name) = match inner.split_once(':') {
                Some((conv, name)) => (ConverterKind::parse_name(conv.trim())?, name.trim()),
                None => (ConverterKind::String, inner.trim()),
            };
            if name.is_empty() {
                return Err(HiveError::Route(format!(
                    "empty parameter name in route '{raw}'"
                )));
            }
            if !seen_names.insert(name.to_string()) {
                return Err(HiveError::Route(format!(
                    "duplicate parameter name '{name}' in route '{raw}'"
                )));
            }
            if converter == ConverterKind::Path && std::mem::replace(&mut has_path, true) {
                return Err(HiveError::Route(format!(
                    "route '{raw}' can have only one `<path:...>`"
                )));
            }
            segments.push(Segment::Param {
                name: name.to_string(),
                converter,
            });
        }

        Ok(Self {
            raw: raw.to_string(),
            segments,
        })
    }

    fn param_names(&self) -> impl Iterator<Item = &str> {
        self.segments.iter().filter_map(|seg| match seg {
            Segment::Param { name, .. } => Some(name.as_str()),
            Segment::Literal(_) => None,
        })
    }

    /// Build a URL from this pattern + parameters (extra params become query string, like Flask).
    pub fn build_url(&self, values: &[(&str, &str)]) -> Result<String, HttpError> {
        let mut map: HashMap<&str, &str> = values.iter().copied().collect();
        let mut path_parts = Vec::with_capacity(self.segments.len());

        for seg in &self.segments {
            match seg {
                Segment::Literal(lit) => path_parts.push(lit.clone()),
                Segment::Param { name, converter } => {
                    let val = map.remove(name.as_str()).ok_or_else(|| {
                        HttpError::internal(format!(
                            "url_for missing required parameter '{name}' for rule '{}'",
                            self.raw
                        ))
                    })?;
                    if !converter.validate(val) {
                        return Err(HttpError::internal(format!(
                            "url_for value '{val}' does not match converter {:?} for '{name}'",
                            converter
                        )));
                    }
                    // A path keeps its slashes; everything else in it is escaped.
                    let escaped: Vec<String> = match converter {
                        ConverterKind::Path => val.trim_start_matches('/').split('/').collect(),
                        _ => vec![val],
                    }
                    .into_iter()
                    .map(|part| utf8_percent_encode(part, URL_PART).to_string())
                    .collect();
                    path_parts.push(escaped.join("/"));
                }
            }
        }

        let mut url = format!("/{}", path_parts.join("/"));

        if !map.is_empty() {
            let mut query_pairs: Vec<(&str, &str)> = map.into_iter().collect();
            query_pairs.sort_by_key(|(k, _)| *k);
            let encoded: Vec<String> = query_pairs
                .into_iter()
                .map(|(k, v)| {
                    format!(
                        "{}={}",
                        utf8_percent_encode(k, NON_ALPHANUMERIC),
                        utf8_percent_encode(v, NON_ALPHANUMERIC)
                    )
                })
                .collect();
            url.push('?');
            url.push_str(&encoded.join("&"));
        }

        Ok(url)
    }
}

/// Metadata for a registered route (used by `app.routes()` and `hive routes`).
#[derive(Debug, Clone)]
pub struct RouteInfo {
    pub endpoint: String,
    pub methods: Vec<String>,
    pub rule: String,
    pub blueprint: Option<String>,
    pub doc: crate::doc::RouteDoc,
}

/// Reverse URL lookup registry (powers `url_for`).
#[derive(Debug, Default, Clone)]
pub struct EndpointRegistry {
    endpoints: HashMap<String, Vec<RoutePattern>>,
    routes: Vec<RouteInfo>,
}

impl EndpointRegistry {
    pub fn register(&mut self, info: RouteInfo, pattern: RoutePattern) {
        self.endpoints
            .entry(info.endpoint.clone())
            .or_default()
            .push(pattern);
        self.routes.push(info);
    }

    /// Build the URL of an endpoint. If it has several rules, the first one whose values are
    /// all given is used.
    pub fn url_for(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<String, HttpError> {
        let patterns = self.endpoints.get(endpoint).ok_or_else(|| {
            HttpError::internal(format!("url_for could not find endpoint '{endpoint}'"))
        })?;
        patterns
            .iter()
            .find(|p| {
                p.param_names()
                    .all(|name| params.iter().any(|(k, _)| *k == name))
            })
            .unwrap_or(&patterns[0])
            .build_url(params)
    }

    pub fn routes(&self) -> &[RouteInfo] {
        &self.routes
    }
}

/// Extractor wrapper providing `url_for(...)` inside route handlers.
#[derive(Clone, Debug)]
pub struct UrlFor(pub Arc<EndpointRegistry>);

impl UrlFor {
    pub fn build(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<String, HttpError> {
        self.0.url_for(endpoint, params)
    }
}

pub(crate) struct CompiledRoute {
    pub endpoint: String,
    pub blueprint: Option<String>,
    pub methods: Vec<Method>,
    pub pattern: RoutePattern,
    pub handler: Arc<dyn ErasedHandler>,
    pub source: Option<TypeId>,
    pub doc: crate::doc::RouteDoc,
}

pub(crate) enum MatchOutcome {
    Matched {
        endpoint: String,
        blueprint: Option<String>,
        handler: Arc<dyn ErasedHandler>,
        params: HashMap<String, String>,
    },
    /// The URL exists, but not for this method. `allowed` is what it does take.
    MethodNotAllowed {
        allowed: Vec<String>,
        blueprint: Option<String>,
    },
    /// Only the rule with a `/` at the end exists: send the visitor there, like Flask.
    AddSlash,
    NotFound,
}

/// One position in the tree of rules; each URL part moves one level down.
#[derive(Default)]
struct Node {
    literals: HashMap<String, Node>,
    /// Sorted by converter, so the most specific is tried first.
    params: Vec<(ConverterKind, Node)>,
    /// Routes ending here, as indexes into [`CompiledRouter::routes`].
    routes: Vec<usize>,
}

/// Finds the route of a URL, trying the next best rule when one turns out not to fit.
pub(crate) struct CompiledRouter {
    root: Node,
    routes: Vec<CompiledRoute>,
    registry: Arc<EndpointRegistry>,
}

struct Search<'r, 'p> {
    router: &'r CompiledRouter,
    method: &'p Method,
    parts: &'p [Cow<'p, str>],
    values: Vec<String>,
    /// Routes that fit the URL but not the method.
    other_methods: Vec<usize>,
}

impl Search<'_, '_> {
    /// Returns the index of the route for `parts[at..]` below `node`.
    fn find(&mut self, node: &Node, at: usize) -> Option<usize> {
        let Some(part) = self.parts.get(at) else {
            let routes = &self.router.routes;
            let takes = |m: &Method| {
                node.routes
                    .iter()
                    .copied()
                    .find(|i| routes[*i].methods.contains(m))
            };
            let found = takes(self.method).or_else(|| {
                (*self.method == Method::HEAD)
                    .then(|| takes(&Method::GET))
                    .flatten()
            });
            if found.is_none() {
                self.other_methods.extend(&node.routes);
            }
            return found;
        };

        if let Some(next) = node.literals.get(part.as_ref())
            && let Some(hit) = self.find(next, at + 1)
        {
            return Some(hit);
        }
        for (converter, next) in &node.params {
            // `<path:...>` may take several parts; every other converter takes one.
            let last = match converter {
                ConverterKind::Path => self.parts.len(),
                _ => at + 1,
            };
            let first = if next.literals.is_empty() && next.params.is_empty() {
                last
            } else {
                at + 1
            };
            for end in first..=last {
                let value = self.parts[at..end].join("/");
                if !converter.validate(&value) {
                    continue;
                }
                self.values.push(value);
                if let Some(hit) = self.find(next, end) {
                    return Some(hit);
                }
                self.values.pop();
            }
        }
        None
    }
}

impl CompiledRouter {
    pub fn build(routes: Vec<CompiledRoute>) -> Result<Self, HiveError> {
        let mut registry = EndpointRegistry::default();
        let mut root = Node::default();
        let mut sources: HashMap<&str, Option<TypeId>> = HashMap::new();

        for (index, route) in routes.iter().enumerate() {
            // One name for two handlers would make `url_for` pick one at random.
            if let Some(first) = sources.insert(&route.endpoint, route.source)
                && (first.is_none() || first != route.source)
            {
                return Err(HiveError::Route(format!(
                    "two handlers are both named `{}`; give one another name with \
                     `endpoint = \"...\"`",
                    route.endpoint
                )));
            }

            let mut node = &mut root;
            for segment in &route.pattern.segments {
                node = match segment {
                    Segment::Literal(text) => node.literals.entry(text.clone()).or_default(),
                    Segment::Param { converter, .. } => {
                        let at = match node.params.binary_search_by_key(converter, |(c, _)| *c) {
                            Ok(at) => at,
                            Err(at) => {
                                node.params.insert(at, (*converter, Node::default()));
                                at
                            }
                        };
                        &mut node.params[at].1
                    }
                };
            }
            for other in node.routes.iter().map(|i| &routes[*i]) {
                if let Some(method) = route.methods.iter().find(|m| other.methods.contains(m)) {
                    return Err(HiveError::Route(format!(
                        "{method} {} is defined twice, by `{}` and `{}`",
                        route.pattern.raw, other.endpoint, route.endpoint
                    )));
                }
            }
            node.routes.push(index);

            registry.register(
                RouteInfo {
                    endpoint: route.endpoint.clone(),
                    methods: method_names(&route.methods),
                    rule: route.pattern.raw.clone(),
                    blueprint: route.blueprint.clone(),
                    doc: route.doc.clone(),
                },
                route.pattern.clone(),
            );
        }

        Ok(Self {
            root,
            routes,
            registry: Arc::new(registry),
        })
    }

    pub fn registry(&self) -> Arc<EndpointRegistry> {
        Arc::clone(&self.registry)
    }

    pub fn match_request(&self, method: &Method, path: &str) -> MatchOutcome {
        let mut parts: Vec<Cow<'_, str>> = path
            .strip_prefix('/')
            .unwrap_or(path)
            .split('/')
            .map(|part| percent_decode_str(part).decode_utf8_lossy())
            .collect();

        let (hit, values, other_methods) = self.search(method, &parts);
        if let Some(index) = hit {
            let route = &self.routes[index];
            return MatchOutcome::Matched {
                endpoint: route.endpoint.clone(),
                blueprint: route.blueprint.clone(),
                handler: Arc::clone(&route.handler),
                params: route
                    .pattern
                    .param_names()
                    .map(str::to_string)
                    .zip(values)
                    .collect(),
            };
        }

        if let Some(first) = other_methods.first() {
            let mut methods = vec![Method::OPTIONS];
            methods.extend(
                other_methods
                    .iter()
                    .flat_map(|i| self.routes[*i].methods.iter().cloned()),
            );
            return MatchOutcome::MethodNotAllowed {
                allowed: method_names(&methods),
                blueprint: self.routes[*first].blueprint.clone(),
            };
        }

        if !path.ends_with('/') {
            parts.push(Cow::Borrowed(""));
            if self.search(method, &parts).0.is_some() {
                return MatchOutcome::AddSlash;
            }
        }
        MatchOutcome::NotFound
    }

    fn search(
        &self,
        method: &Method,
        parts: &[Cow<'_, str>],
    ) -> (Option<usize>, Vec<String>, Vec<usize>) {
        let mut search = Search {
            router: self,
            method,
            parts,
            values: Vec::new(),
            other_methods: Vec::new(),
        };
        let hit = search.find(&self.root, 0);
        (hit, search.values, search.other_methods)
    }
}

/// Sorted method names; `GET` also means `HEAD`.
fn method_names(methods: &[Method]) -> Vec<String> {
    let mut names: Vec<String> = methods.iter().map(|m| m.to_string()).collect();
    if methods.contains(&Method::GET) {
        names.push("HEAD".to_string());
    }
    names.sort();
    names.dedup();
    names
}

/// Join a blueprint prefix and a rule: `/admin` + `/` is `/admin/`, `/admin` + `` is `/admin`.
pub fn join_paths(prefix: &str, rule: &str) -> String {
    let prefix = prefix.trim_matches('/');
    let rule = match (prefix.is_empty(), rule) {
        (false, "") => return format!("/{prefix}"),
        _ => rule.trim_start_matches('/'),
    };
    if prefix.is_empty() {
        format!("/{rule}")
    } else {
        format!("/{prefix}/{rule}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::into_erased;

    fn router(rules: &[(&str, Method)]) -> Result<CompiledRouter, HiveError> {
        CompiledRouter::build(
            rules
                .iter()
                .map(|(rule, method)| CompiledRoute {
                    endpoint: format!("{method} {rule}"),
                    blueprint: None,
                    methods: vec![method.clone()],
                    pattern: RoutePattern::parse(rule).unwrap(),
                    handler: into_erased(|| async { "" }),
                    source: None,
                    doc: Default::default(),
                })
                .collect(),
        )
    }

    fn go(r: &CompiledRouter, method: Method, path: &str) -> String {
        match r.match_request(&method, path) {
            MatchOutcome::Matched {
                endpoint, params, ..
            } => {
                let mut params: Vec<_> = params.iter().map(|(k, v)| format!(" {k}={v}")).collect();
                params.sort();
                format!("{endpoint}{}", params.concat())
            }
            MatchOutcome::MethodNotAllowed { allowed, .. } => format!("405 {}", allowed.join(",")),
            MatchOutcome::AddSlash => "add slash".into(),
            MatchOutcome::NotFound => "404".into(),
        }
    }

    #[test]
    fn most_specific_rule_wins_and_others_are_tried() {
        let get = Method::GET;
        let r = router(&[
            ("/n/<path:rest>", Method::GET),
            ("/n/<name>/edit", Method::GET),
            ("/n/<int:id>", Method::GET),
            ("/n/<int:id>", Method::DELETE),
            ("/n/new", Method::GET),
            ("/wiki/<path:page>/edit", Method::GET),
        ])
        .unwrap();
        assert_eq!(go(&r, get.clone(), "/n/new"), "GET /n/new");
        assert_eq!(go(&r, get.clone(), "/n/5"), "GET /n/<int:id> id=5");
        assert_eq!(go(&r, get.clone(), "/n/abc"), "GET /n/<path:rest> rest=abc");
        assert_eq!(
            go(&r, get.clone(), "/n/5/edit"),
            "GET /n/<name>/edit name=5"
        );
        assert_eq!(go(&r, get.clone(), "/n/5/x"), "GET /n/<path:rest> rest=5/x");
        assert_eq!(
            go(&r, get.clone(), "/wiki/a/b/edit"),
            "GET /wiki/<path:page>/edit page=a/b"
        );
        assert_eq!(
            go(&r, get.clone(), "/n/a%20b%C3%A9"),
            "GET /n/<path:rest> rest=a bé"
        );
        assert_eq!(go(&r, Method::DELETE, "/n/5"), "DELETE /n/<int:id> id=5");
        assert_eq!(go(&r, Method::PUT, "/n/5"), "405 DELETE,GET,HEAD,OPTIONS");
        assert_eq!(go(&r, get, "/n/"), "404");
    }

    #[test]
    fn trailing_slash_follows_flask() {
        let r = router(&[("/about/", Method::GET), ("/plain", Method::GET)]).unwrap();
        assert_eq!(go(&r, Method::GET, "/about/"), "GET /about/");
        assert_eq!(go(&r, Method::GET, "/about"), "add slash");
        assert_eq!(go(&r, Method::GET, "/plain/"), "404");
    }

    #[test]
    fn clashing_rules_are_an_error() {
        let err = router(&[("/a/<x>", Method::GET), ("/a/<y>", Method::GET)])
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("GET /a/<y> is defined twice"), "{err}");
        assert!(RoutePattern::parse("/a/<x>.html").is_err());
        assert!(RoutePattern::parse("/<path:a>/<path:b>").is_err());
    }

    #[test]
    fn join_paths_like_flask() {
        assert_eq!(join_paths("/admin", "/"), "/admin/");
        assert_eq!(join_paths("/admin", ""), "/admin");
        assert_eq!(join_paths("", "/x"), "/x");
        assert_eq!(join_paths("admin/", "x"), "/admin/x");
        assert_eq!(join_paths("", ""), "/");
    }

    #[test]
    fn url_for_escapes_paths() {
        let p = RoutePattern::parse("/static/<path:f>").unwrap();
        assert_eq!(
            p.build_url(&[("f", "img/a#b c.txt")]).unwrap(),
            "/static/img/a%23b%20c.txt"
        );
        assert_eq!(
            RoutePattern::parse("/a/").unwrap().build_url(&[]).unwrap(),
            "/a/"
        );
    }
}
