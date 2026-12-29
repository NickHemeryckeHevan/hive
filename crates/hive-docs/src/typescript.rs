//! A TypeScript client from the OpenAPI document. One file, needs nothing else.

use std::collections::BTreeSet;
use std::fmt::Write;

use hive_core::schema::Value;

/// The client for an API described by [`openapi`](crate::openapi()).
pub fn client(api: &Value) -> String {
    let mut out = String::from(
        "// Made by Hive from the handlers of the API. Don't edit: run `hive types` again.\n",
    );
    if let Some(schemas) = api["components"]["schemas"].as_object() {
        for (name, schema) in schemas {
            out.push('\n');
            comment(&mut out, "", schema["description"].as_str());
            let plain_object = schema["type"] == "object" && schema["properties"].is_object();
            if plain_object {
                let _ = writeln!(out, "export interface {name} {}", type_of(schema, ""));
            } else {
                let _ = writeln!(out, "export type {name} = {};", type_of(schema, ""));
            }
        }
    }
    out.push_str(include_str!("../page/client.ts"));

    let mut taken = BTreeSet::new();
    if let Some(paths) = api["paths"].as_object() {
        for (path, methods) in paths {
            for (method, operation) in methods.as_object().into_iter().flatten() {
                function(&mut out, api, path, method, operation, &mut taken);
            }
        }
    }
    out.push_str("  };\n}\n\n/** The API at the address of this page. For another one use `createApi({ base })`. */\nexport const api = createApi();\n");
    out
}

fn function(
    out: &mut String,
    api: &Value,
    path: &str,
    method: &str,
    operation: &Value,
    taken: &mut BTreeSet<String>,
) {
    let answer = &operation["responses"];
    let success = answer.get("200").or(answer.get("201"));
    let content = success.and_then(|r| r["content"].as_object()?.iter().next());
    let (reads, returns) = match content {
        Some((kind, _)) if kind == "text/event-stream" => return, // that is for EventSource
        Some((kind, body)) if kind == "application/json" => {
            ("json", type_of(&body["schema"], "    "))
        }
        Some(_) => ("text", "string".to_string()),
        None if operation["x-hive-unknown-answer"] == true => ("any", "unknown".to_string()),
        None => ("none", "void".to_string()),
    };

    let id = operation["operationId"].as_str().unwrap_or("call");
    let short = camel(id.rsplit('.').next().unwrap_or(id));
    // `api.get_user` is `getUser`, unless `admin.get_user` had that name first.
    let name = if taken.contains(&short) {
        camel(id)
    } else {
        short
    };
    taken.insert(name.clone());

    let mut args = Vec::new();
    let mut url = path.to_string();
    let mut options = Vec::new();
    let mut optional = Vec::new();
    for parameter in operation["parameters"].as_array().into_iter().flatten() {
        let (raw, schema) = (
            parameter["name"].as_str().unwrap_or("value"),
            &parameter["schema"],
        );
        if parameter["in"] == "path" {
            let arg = safe(&camel(raw));
            args.push(format!("{arg}: {}", type_of(schema, "")));
            let escape = if schema["x-path"] == true {
                "escapePath"
            } else {
                "encodeURIComponent"
            };
            url = url.replace(&format!("{{{raw}}}"), &format!("${{{escape}({arg})}}"));
        } else {
            options.push("query");
            let ty = type_of(schema, "");
            let needed = api["components"]["schemas"][&ty]["required"].is_array();
            if needed {
                args.push(format!("query: {ty}"));
            } else {
                optional.push(format!("query?: {ty}"));
            }
        }
    }
    if let Some(body) = operation["requestBody"]["content"].as_object() {
        for (kind, content) in body {
            let (option, ty) = match kind.as_str() {
                "application/json" => ("json", type_of(&content["schema"], "")),
                "multipart/form-data" => ("files", "FormData".to_string()),
                _ => ("form", type_of(&content["schema"], "")),
            };
            args.push(format!("{option}: {ty}"));
            options.push(option);
        }
    }
    args.extend(optional);

    let summary = operation["summary"].as_str().filter(|s| !s.is_empty());
    comment(out, "    ", summary);
    let url = if url.contains("${") {
        format!("`{url}`")
    } else {
        format!("{url:?}")
    };
    let options = if options.is_empty() {
        String::new()
    } else {
        format!(", {{ {} }}", options.join(", "))
    };
    let _ = writeln!(
        out,
        "    {name}: ({}) => call<{returns}>({:?}, {url}, {reads:?}{options}),",
        args.join(", "),
        method.to_uppercase(),
    );
}

fn comment(out: &mut String, indent: &str, text: Option<&str>) {
    if let Some(text) = text {
        // `*/` would end the comment.
        let text = text
            .replace("*/", "* /")
            .replace('\n', &format!("\n{indent} * "));
        let _ = writeln!(out, "{indent}/** {text} */");
    }
}

/// A JSON Schema as a TypeScript type.
fn type_of(schema: &Value, indent: &str) -> String {
    if let Some(name) = schema["$ref"].as_str() {
        return name.rsplit('/').next().unwrap_or(name).to_string();
    }
    if let Some(value) = schema.get("const") {
        return value.to_string();
    }
    if let Some(all) = schema["enum"].as_array() {
        return join(all.iter().map(Value::to_string), " | ");
    }
    for word in ["oneOf", "anyOf"] {
        if let Some(any) = schema[word].as_array() {
            return join(any.iter().map(|s| type_of(s, indent)), " | ");
        }
    }
    if let Some(all) = schema["allOf"].as_array() {
        let part = |s: &Value| {
            let ty = type_of(s, indent);
            if ty.contains(" | ") && !ty.starts_with('{') {
                format!("({ty})")
            } else {
                ty
            }
        };
        return join(all.iter().map(part), " & ");
    }
    match &schema["type"] {
        Value::Array(kinds) => {
            let one = |kind: &Value| {
                let mut single = schema.clone();
                single["type"] = kind.clone();
                type_of(&single, indent)
            };
            join(kinds.iter().map(one), " | ")
        }
        Value::String(kind) => match kind.as_str() {
            "integer" | "number" => "number".into(),
            "boolean" => "boolean".into(),
            "null" => "null".into(),
            "string" if schema["format"] == "binary" => "Blob".into(),
            "string" => "string".into(),
            "array" => {
                let item = type_of(&schema["items"], indent);
                let simple = item.chars().all(|c| c.is_alphanumeric() || c == '_');
                if simple {
                    format!("{item}[]")
                } else {
                    format!("Array<{item}>")
                }
            }
            "object" => object(schema, indent),
            _ => "unknown".into(),
        },
        _ => "unknown".into(),
    }
}

fn object(schema: &Value, indent: &str) -> String {
    let Some(properties) = schema["properties"].as_object() else {
        return match schema.get("additionalProperties") {
            Some(values) => format!("Record<string, {}>", type_of(values, indent)),
            None => "Record<string, unknown>".into(),
        };
    };
    if properties.is_empty() {
        return "{}".into();
    }
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let deeper = format!("{indent}  ");
    let mut out = String::from("{\n");
    let order: Vec<&str> = schema["x-order"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let place = |name: &str| order.iter().position(|o| *o == name);
    let mut properties: Vec<_> = properties.iter().collect();
    properties.sort_by_key(|(name, _)| place(name));
    for (name, property) in properties {
        comment(&mut out, &deeper, property["description"].as_str());
        let mark = if required.contains(&name.as_str()) {
            ""
        } else {
            "?"
        };
        let _ = writeln!(
            out,
            "{deeper}{}{mark}: {};",
            key(name),
            type_of(property, &deeper)
        );
    }
    out.push_str(indent);
    out.push('}');
    out
}

fn join(parts: impl Iterator<Item = String>, with: &str) -> String {
    let mut seen = Vec::new();
    for part in parts {
        if !seen.contains(&part) {
            seen.push(part);
        }
    }
    if seen.is_empty() {
        "never".into()
    } else {
        seen.join(with)
    }
}

fn is_name(raw: &str) -> bool {
    !raw.starts_with(|c: char| c.is_ascii_digit())
        && !raw.is_empty()
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn key(name: &str) -> String {
    if is_name(name) {
        name.to_string()
    } else {
        Value::from(name).to_string()
    }
}

/// `tasks.get_user` → `tasksGetUser`
fn camel(raw: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in raw.chars() {
        if !c.is_ascii_alphanumeric() {
            up = !out.is_empty();
        } else if std::mem::take(&mut up) {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    if is_name(&out) {
        out
    } else {
        format!("_{out}")
    }
}

/// An argument can't be called `default` or like something the client uses itself.
fn safe(name: &str) -> String {
    const TAKEN: &[&str] = &[
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
        "json",
        "form",
        "files",
        "query",
        "call",
    ];
    if TAKEN.contains(&name) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}
