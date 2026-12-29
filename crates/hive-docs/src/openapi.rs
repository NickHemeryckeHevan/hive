//! The routes as an OpenAPI 3.1 document.

use hive_core::CompiledApp;
use hive_core::doc::{InputKind, OutputDoc};
use hive_core::router::{ConverterKind, RouteInfo, RoutePattern, Segment};
use hive_core::schema::{Types, Value, json};

use crate::ApiDocs;

/// Describe the listed routes of `app`.
pub fn openapi(app: &CompiledApp, docs: &ApiDocs) -> Value {
    let mut types = Types::new();
    let mut paths = serde_json::Map::new();
    let mut routes: Vec<RouteInfo> = app
        .routes()
        .into_iter()
        .filter(|r| shown(r, docs))
        .collect();
    // The order in which routes register is not fixed.
    routes.sort_by(|a, b| (&a.rule, &a.methods).cmp(&(&b.rule, &b.methods)));

    for route in &routes {
        let Ok(pattern) = RoutePattern::parse(&route.rule) else {
            continue;
        };
        let path: String = pattern
            .segments
            .iter()
            .map(|segment| match segment {
                Segment::Literal(text) => format!("/{text}"),
                Segment::Param { name, .. } => format!("/{{{name}}}"),
            })
            .collect();
        // HEAD comes with every GET.
        let methods: Vec<&String> = route.methods.iter().filter(|m| *m != "HEAD").collect();
        for method in &methods {
            let operation = operation(route, method, methods.len() > 1, &pattern, &mut types);
            let entry = paths.entry(path.clone()).or_insert_with(|| json!({}));
            entry[method.to_ascii_lowercase()] = operation;
        }
    }

    types.named::<Problem>(|_| problem_schema());
    json!({
        "openapi": "3.1.0",
        "info": { "title": docs.title, "version": docs.version },
        "paths": paths,
        "components": { "schemas": types.into_schemas() },
    })
}

/// The error answer of Hive.
struct Problem;

fn problem_schema() -> Value {
    json!({
        "type": "object",
        "description": "What went wrong",
        "properties": {
            "error": { "type": "string" },
            "status": { "type": "integer" },
            "fields": {
                "type": "object",
                "description": "What is wrong with each field",
                "additionalProperties": { "type": "string" },
            },
            "request_id": { "type": "string", "description": "To find it in the log" },
        },
        "required": ["error", "status"],
    })
}

fn shown(route: &RouteInfo, docs: &ApiDocs) -> bool {
    let below = |path: &String| {
        route
            .rule
            .strip_prefix(path.trim_end_matches('/'))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    route.doc.listed
        && !matches!(route.doc.output, OutputDoc::Html)
        && (docs.only.is_empty() || docs.only.iter().any(below))
}

fn operation(
    route: &RouteInfo,
    method: &str,
    several: bool,
    pattern: &RoutePattern,
    types: &mut Types,
) -> Value {
    let (summary, text) = match route.doc.text.split_once('\n') {
        Some((first, rest)) => (first, rest.trim()),
        None => (route.doc.text, ""),
    };
    let mut out = json!({ "operationId": route.endpoint, "summary": summary });
    if !text.is_empty() {
        out["description"] = text.into();
    }
    if let Some(blueprint) = &route.blueprint {
        out["tags"] = json!([blueprint]);
    }
    if several {
        out["operationId"] = format!("{}_{}", route.endpoint, method.to_ascii_lowercase()).into();
    }

    let mut parameters: Vec<Value> = Vec::new();
    for segment in &pattern.segments {
        if let Segment::Param { name, converter } = segment {
            let schema = match converter {
                ConverterKind::Int => json!({ "type": "integer" }),
                ConverterKind::Uint => json!({ "type": "integer", "minimum": 0 }),
                ConverterKind::Float => json!({ "type": "number" }),
                ConverterKind::Uuid => json!({ "type": "string", "format": "uuid" }),
                ConverterKind::String => json!({ "type": "string" }),
                ConverterKind::Path => json!({ "type": "string", "x-path": true }),
            };
            parameters
                .push(json!({ "name": name, "in": "path", "required": true, "schema": schema }));
        }
    }

    // Types without `Schema` are still named, so the page can say what to do about it.
    let mut undescribed = Vec::new();
    for input in &route.doc.inputs {
        let schema = match (&input.schema, input.kind) {
            (Some(schema), _) => (schema.schema)(types),
            (None, InputKind::Files) => json!({
                "type": "object",
                "additionalProperties": { "type": "string", "format": "binary" },
            }),
            (None, _) => {
                undescribed.push(input.rust);
                json!({})
            }
        };
        let content = match input.kind {
            InputKind::Query => {
                if input.schema.is_some() {
                    parameters.push(json!({
                        "name": "query", "in": "query", "style": "form", "explode": true,
                        "schema": schema,
                    }));
                }
                continue;
            }
            InputKind::Json => "application/json",
            InputKind::Form => "application/x-www-form-urlencoded",
            InputKind::Files => "multipart/form-data",
        };
        out["requestBody"] = json!({
            "required": true,
            "content": { content: { "schema": schema } },
        });
    }
    if !parameters.is_empty() {
        out["parameters"] = parameters.into();
    }

    let mut responses = serde_json::Map::new();
    match &route.doc.output {
        OutputDoc::Json {
            status,
            rust,
            schema,
        } => {
            let schema = match schema {
                Some(schema) => (schema.schema)(types),
                None => {
                    undescribed.push(rust);
                    json!({})
                }
            };
            let text = if *status == 201 { "Made" } else { "OK" };
            responses.insert(
                status.to_string(),
                json!({ "description": text, "content": { "application/json": { "schema": schema } } }),
            );
        }
        OutputDoc::Text => {
            responses.insert("200".into(), of_type("text/plain"));
        }
        OutputDoc::Html => {
            responses.insert("200".into(), of_type("text/html"));
        }
        OutputDoc::Events => {
            responses.insert("200".into(), of_type("text/event-stream"));
        }
        OutputDoc::Empty => {
            responses.insert("200".into(), json!({ "description": "OK" }));
        }
        OutputDoc::Unknown => {
            responses.insert("200".into(), json!({ "description": "OK" }));
            out["x-hive-unknown-answer"] = true.into();
        }
    }
    let problem = types.named::<Problem>(|_| problem_schema());
    responses.insert(
        "default".into(),
        json!({ "description": "Error", "content": { "application/json": { "schema": problem } } }),
    );
    out["responses"] = responses.into();
    if !undescribed.is_empty() {
        out["x-hive-undescribed"] = undescribed.into();
    }
    out
}

fn of_type(content: &str) -> Value {
    json!({ "description": "OK", "content": { content: { "schema": { "type": "string" } } } })
}
