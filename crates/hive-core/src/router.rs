use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use http::Method;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use uuid::Uuid;

use crate::error::{HiveError, HttpError};
use crate::handler::ErasedHandler;

/// Built-in Flask-style URL parameter converters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConverterKind {
    String,
    Int,
    Uint,
    Float,
    Uuid,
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
            Self::Path => !raw.is_empty(),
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
    pub segments: Vec<Segment>,
    /// Normalized pattern registered in `matchit` (e.g. `/users/{p0}/files/{*p1}`).
    pub matchit_pattern: String,
    /// Ordered list of `(matchit_key, param_name, converter)`.
    pub params: Vec<(String, String, ConverterKind)>,
}

impl RoutePattern {
    pub fn parse(raw: &str) -> Result<Self, HiveError> {
        if !raw.starts_with('/') {
            return Err(HiveError::Route(format!(
                "route rule '{raw}' must start with '/'"
            )));
        }

        if raw == "/" {
            return Ok(Self {
                raw: "/".to_string(),
                segments: Vec::new(),
                matchit_pattern: "/".to_string(),
                params: Vec::new(),
            });
        }

        let trimmed = raw.trim_start_matches('/');
        let parts: Vec<&str> = trimmed.split('/').collect();
        let mut segments = Vec::with_capacity(parts.len());
        let mut matchit_parts = Vec::with_capacity(parts.len());
        let mut params = Vec::new();
        let mut seen_names = HashSet::new();

        for (idx, part) in parts.iter().enumerate() {
            if part.starts_with('<') && part.ends_with('>') {
                let inner = &part[1..part.len() - 1];
                let (converter, name) = if let Some((conv, name)) = inner.split_once(':') {
                    (ConverterKind::parse_name(conv.trim())?, name.trim())
                } else {
                    (ConverterKind::String, inner.trim())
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

                let key = format!("p{}", params.len());
                if converter == ConverterKind::Path {
                    if idx + 1 != parts.len() {
                        return Err(HiveError::Route(format!(
                            "`<path:{name}>` converter must be the final segment in '{raw}'"
                        )));
                    }
                    matchit_parts.push(format!("{{*{key}}}"));
                } else {
                    matchit_parts.push(format!("{{{key}}}"));
                }

                params.push((key, name.to_string(), converter.clone()));
                segments.push(Segment::Param {
                    name: name.to_string(),
                    converter,
                });
            } else {
                segments.push(Segment::Literal((*part).to_string()));
                matchit_parts.push((*part).to_string());
            }
        }

        let matchit_pattern = format!("/{}", matchit_parts.join("/"));
        Ok(Self {
            raw: raw.to_string(),
            segments,
            matchit_pattern,
            params,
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
                        return Err(HttpError::bad_request(format!(
                            "url_for value '{val}' does not match converter {:?} for '{name}'",
                            converter
                        )));
                    }
                    if *converter == ConverterKind::Path {
                        path_parts.push(val.trim_start_matches('/').to_string());
                    } else {
                        path_parts.push(
                            utf8_percent_encode(val, NON_ALPHANUMERIC).to_string(),
                        );
                    }
                }
            }
        }

        let mut url = if path_parts.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", path_parts.join("/"))
        };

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
}

/// Reverse URL lookup registry (powers `url_for`).
#[derive(Debug, Default, Clone)]
pub struct EndpointRegistry {
    endpoints: HashMap<String, RoutePattern>,
    routes: Vec<RouteInfo>,
}

impl EndpointRegistry {
    pub fn register(&mut self, info: RouteInfo, pattern: RoutePattern) {
        self.endpoints
            .entry(info.endpoint.clone())
            .or_insert(pattern);
        self.routes.push(info);
    }

    pub fn url_for(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<String, HttpError> {
        let pattern = self.endpoints.get(endpoint).ok_or_else(|| {
            HttpError::internal(format!("url_for could not find endpoint '{endpoint}'"))
        })?;
        pattern.build_url(params)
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
}

#[derive(Default)]
struct RouteSlot {
    candidates: Vec<CompiledRoute>,
}

pub(crate) enum MatchOutcome {
    Matched {
        endpoint: String,
        blueprint: Option<String>,
        handler: Arc<dyn ErasedHandler>,
        params: HashMap<String, String>,
    },
    MethodNotAllowed {
        allowed: Vec<String>,
        blueprint: Option<String>,
    },
    NotFound,
}

/// Compiled radix-tree router supporting Flask URL converters & method dispatch.
pub(crate) struct CompiledRouter {
    tree: matchit::Router<RouteSlot>,
    registry: Arc<EndpointRegistry>,
}

impl CompiledRouter {
    pub fn build(routes: Vec<CompiledRoute>) -> Result<Self, HiveError> {
        let mut grouped: HashMap<String, Vec<CompiledRoute>> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut registry = EndpointRegistry::default();

        for route in routes {
            let mut methods_str: Vec<String> = route
                .methods
                .iter()
                .map(|m| m.as_str().to_string())
                .collect();
            if route.methods.contains(&Method::GET) && !route.methods.contains(&Method::HEAD) {
                methods_str.push("HEAD".to_string());
            }
            methods_str.sort();
            methods_str.dedup();

            registry.register(
                RouteInfo {
                    endpoint: route.endpoint.clone(),
                    methods: methods_str,
                    rule: route.pattern.raw.clone(),
                    blueprint: route.blueprint.clone(),
                },
                route.pattern.clone(),
            );

            let key = route.pattern.matchit_pattern.clone();
            if !grouped.contains_key(&key) {
                order.push(key.clone());
            }
            grouped.entry(key).or_default().push(route);
        }

        let mut tree = matchit::Router::new();
        for key in order {
            if let Some(candidates) = grouped.remove(&key) {
                tree.insert(&key, RouteSlot { candidates })
                    .map_err(|e| HiveError::Route(format!("failed inserting route '{key}': {e}")))?;
            }
        }

        Ok(Self {
            tree,
            registry: Arc::new(registry),
        })
    }

    pub fn registry(&self) -> Arc<EndpointRegistry> {
        Arc::clone(&self.registry)
    }

    pub fn match_request(&self, method: &Method, path: &str) -> MatchOutcome {
        let Ok(matched) = self.tree.at(path) else {
            return MatchOutcome::NotFound;
        };

        let mut allowed_methods: Vec<String> = Vec::new();
        let mut matched_blueprint: Option<String> = None;

        for candidate in &matched.value.candidates {
            let mut extracted = HashMap::with_capacity(candidate.pattern.params.len());
            let mut valid = true;

            for (matchit_key, param_name, converter) in &candidate.pattern.params {
                match matched.params.get(matchit_key) {
                    Some(raw_val) => {
                        let decoded = percent_encoding::percent_decode_str(raw_val)
                            .decode_utf8_lossy()
                            .into_owned();
                        if !converter.validate(&decoded) {
                            valid = false;
                            break;
                        }
                        extracted.insert(param_name.clone(), decoded);
                    }
                    None => {
                        valid = false;
                        break;
                    }
                }
            }

            if !valid {
                continue;
            }

            let method_ok = candidate.methods.contains(method)
                || (*method == Method::HEAD && candidate.methods.contains(&Method::GET));

            if method_ok {
                return MatchOutcome::Matched {
                    endpoint: candidate.endpoint.clone(),
                    blueprint: candidate.blueprint.clone(),
                    handler: Arc::clone(&candidate.handler),
                    params: extracted,
                };
            }

            if matched_blueprint.is_none() {
                matched_blueprint = candidate.blueprint.clone();
            }
            for m in &candidate.methods {
                let s = m.as_str().to_string();
                if !allowed_methods.contains(&s) {
                    allowed_methods.push(s);
                }
            }
            if candidate.methods.contains(&Method::GET)
                && !allowed_methods.contains(&"HEAD".to_string())
            {
                allowed_methods.push("HEAD".to_string());
            }
        }

        if !allowed_methods.is_empty() {
            allowed_methods.sort();
            MatchOutcome::MethodNotAllowed {
                allowed: allowed_methods,
                blueprint: matched_blueprint,
            }
        } else {
            MatchOutcome::NotFound
        }
    }
}

/// Join a blueprint prefix and a child route rule cleanly.
pub fn join_paths(prefix: &str, rule: &str) -> String {
    let p = prefix.trim_end_matches('/');
    let r = rule.trim_start_matches('/');
    if p.is_empty() && r.is_empty() {
        "/".to_string()
    } else if p.is_empty() {
        format!("/{r}")
    } else if r.is_empty() {
        if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        }
    } else {
        let p_norm = if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        };
        format!("{p_norm}/{r}")
    }
}
