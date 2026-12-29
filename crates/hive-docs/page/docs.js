"use strict";
// Draws openapi.json and lets you call each route. Text only ever goes in as text, never as HTML.

const main = document.getElementById("main");
const list = document.getElementById("list");
let api;

function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (name.startsWith("on")) node.addEventListener(name.slice(2), value);
    else if (name in node && name !== "list") node[name] = value;
    else node.setAttribute(name, value);
  }
  node.append(...children.flat().filter((c) => c !== null && c !== undefined));
  return node;
}

/** Follow `$ref`. */
function open(schema) {
  const name = schema?.$ref?.split("/").pop();
  return name ? { name, ...api.components.schemas[name] } : (schema ?? {});
}

/** All fields of an object, also those it takes over from others. */
function fieldsOf(raw) {
  const schema = open(raw);
  const names = schema["x-order"] ?? Object.keys(schema.properties ?? {});
  const fields = names.map((name) => ({
    name, field: schema.properties[name], required: (schema.required ?? []).includes(name),
  }));
  return fields.concat(...(schema.allOf ?? []).map(fieldsOf));
}

/** A type in a few words: `list of Task`, `text (email)`, `"open" or "done"`. */
function kindOf(raw) {
  if (raw.$ref) return open(raw).name;
  if ("const" in raw) return JSON.stringify(raw.const);
  if (raw.enum) return raw.enum.map((v) => JSON.stringify(v)).join(" or ");
  const any = raw.oneOf ?? raw.anyOf;
  if (any) return any.map(kindOf).join(" or ");
  if (raw.allOf) return "object";
  const words = { string: "text", integer: "whole number", number: "number", boolean: "true or false", null: "null", object: "object" };
  const limits = [];
  const between = (min, max, unit) => {
    if (min !== undefined && max !== undefined) limits.push(`${min} to ${max}${unit}`);
    else if (min !== undefined) limits.push(`at least ${min}${unit}`);
    else if (max !== undefined) limits.push(`at most ${max}${unit}`);
  };
  between(raw.minLength, raw.maxLength, " characters");
  between(raw.minItems, raw.maxItems, " items");
  between(raw.minimum, raw.maximum, "");
  if (raw.format && !/^int/.test(raw.format)) limits.unshift({ uri: "web address" }[raw.format] ?? raw.format);
  const types = [raw.type ?? "anything"].flat().map((type) => {
    if (type === "array") return `list of ${kindOf(raw.items ?? {})}`;
    if (type === "object" && raw.additionalProperties) return `${kindOf(raw.additionalProperties)} by name`;
    return words[type] ?? type;
  });
  return types.join(" or ") + (limits.length ? ` (${limits.join(", ")})` : "");
}

/** A value to start from. */
function example(raw, depth = 0) {
  const schema = open(raw);
  if ("const" in schema) return schema.const;
  if (schema.enum) return schema.enum[0];
  if (schema.oneOf || schema.anyOf) return example((schema.oneOf ?? schema.anyOf)[0], depth);
  if (schema.properties || schema.allOf) {
    if (depth > 4) return {};
    return Object.fromEntries(fieldsOf(schema).map(({ name, field }) => [name, example(field, depth + 1)]));
  }
  switch ([schema.type].flat()[0]) {
    case "string": return { email: "nora@example.com", uri: "https://example.com", uuid: "00000000-0000-4000-8000-000000000000" }[schema.format] ?? "text";
    case "integer": case "number": return schema.minimum ?? Math.min(1, schema.maximum ?? 1);
    case "boolean": return false;
    case "array": return depth > 4 ? [] : [example(schema.items ?? {}, depth + 1)];
    case "object": return {};
    default: return null;
  }
}

function describe(raw, seen = []) {
  const schema = open(raw);
  if (schema.type === "array") return describe(schema.items ?? {}, seen);
  return fieldsOf(raw).map(({ name, field, required }) => {
    const target = open(field.items ?? field).name;
    const deeper = target && !seen.includes(target) ? describe(field, [...seen, target]) : [];
    return el("div", { className: "field" },
      el("b", {}, name), el("span", { className: "kind" }, kindOf(field) + (required ? "" : ", optional")),
      field.description ? el("p", {}, field.description) : null,
      deeper.length ? el("div", { className: "inner" }, deeper) : null);
  });
}

function section(title, raw) {
  const fields = describe(raw);
  return el("div", {}, el("h4", {}, title), fields.length ? fields : el("span", { className: "kind" }, kindOf(raw)));
}

function route(path, method, op) {
  const params = op.parameters ?? [];
  const inPath = params.filter((p) => p.in === "path");
  const query = params.find((p) => p.in === "query");
  const [bodyKind, body] = Object.entries(op.requestBody?.content ?? {})[0] ?? [];
  const [code, good] = Object.entries(op.responses).find(([status]) => status !== "default");
  const [answerKind, answer] = Object.entries(good.content ?? {})[0] ?? [];

  const hints = (op["x-hive-undescribed"] ?? []).map((type) => `Add #[derive(Schema)] to ${type} to describe it here and check it.`);
  if (op["x-hive-unknown-answer"]) hints.push("Say what comes back with -> Reply<Json<…>> instead of -> Reply.");

  return el("section", { className: "route", id: op.operationId },
    el("h3", {}, el("span", { className: `method ${method}` }, method.toUpperCase()), el("span", { className: "path" }, path)),
    op.summary ? el("p", { className: "about" }, [op.summary, op.description].filter(Boolean).join("\n")) : null,
    hints.map((hint) => el("p", { className: "hint" }, hint)),
    el("div", { className: "sides" },
      query ? section("Query", query.schema) : null,
      body ? section("Body", body.schema) : null,
      answer ? section(`Answer ${code}${open(answer.schema).type === "array" ? `: ${kindOf(open(answer.schema))}` : ""}`, answer.schema) : null),
    answerKind === "text/event-stream" ? null : tryIt(path, method, inPath, query, bodyKind, body));
}

function tryIt(path, method, inPath, query, bodyKind, body) {
  const inputs = [];
  const input = (group, name, schema, value = "") => {
    const file = schema.format === "binary";
    const node = el("input", { name, value, autocomplete: "off", type: file ? "file" : "text" });
    const label = el("label", {}, el("span", {}, name), node);
    inputs.push({ group, name, schema, node, label });
    return label;
  };
  const byName = (group, schema) => fieldsOf(schema).map(({ name, field, required }) =>
    input(group, name, field, required ? String(example(field) ?? "") : ""));

  const rows = inPath.map((p) => input("path", p.name, p.schema, String(example(p.schema))));
  if (query) rows.push(...byName("query", query.schema));
  let text;
  if (bodyKind === "application/json") {
    const start = JSON.stringify(example(body.schema), null, 2);
    text = el("textarea", { value: start, rows: Math.min(14, start.split("\n").length + 1), spellcheck: false, ariaLabel: "Body" });
    rows.push(el("label", { className: "wide" }, text));
  } else if (bodyKind === "multipart/form-data") {
    rows.push(input("body", "file", { format: "binary" }));
  } else if (body) {
    rows.push(...byName("body", body.schema));
  }

  const result = el("div", { className: "answer" });
  const send = async (event) => {
    event.preventDefault();
    for (const { label } of inputs) label.querySelector(".wrong")?.remove();
    const of = (group) => inputs.filter((i) => i.group === group);
    let url = path;
    for (const { name, node, schema } of of("path")) {
      const parts = schema["x-path"] ? node.value.split("/") : [node.value];
      url = url.replace(`{${name}}`, parts.map(encodeURIComponent).join("/"));
    }
    const asked = new URLSearchParams(of("query").filter((i) => i.node.value !== "").map((i) => [i.name, i.node.value]));
    if ([...asked].length) url += `?${asked}`;

    const headers = { accept: "application/json" };
    const token = document.getElementById("token").value.trim();
    if (token) headers.authorization = token;
    let sent;
    if (text) {
      headers["content-type"] = bodyKind;
      sent = text.value;
    } else if (bodyKind === "multipart/form-data") {
      sent = new FormData();
      for (const { name, node } of of("body")) if (node.files[0]) sent.append(name, node.files[0]);
    } else if (body) {
      sent = new URLSearchParams(of("body").filter((i) => i.node.value !== "").map((i) => [i.name, i.node.value]));
    }

    const start = performance.now();
    try {
      const got = await fetch(url, { method: method.toUpperCase(), headers, body: sent });
      let shown = await got.text();
      const took = Math.round(performance.now() - start);
      try {
        const value = JSON.parse(shown);
        shown = JSON.stringify(value, null, 2);
        for (const [name, problem] of Object.entries(got.ok ? {} : value.fields ?? {})) {
          inputs.find((i) => i.name === name)?.label.append(el("span", { className: "wrong" }, problem));
        }
      } catch { /* not JSON: show it as it came */ }
      result.replaceChildren(
        el("span", { className: got.ok ? "status ok" : "status" }, `${got.status} ${got.statusText}`),
        el("span", { className: "soft" }, `  ${took} ms`),
        shown ? el("pre", {}, shown) : null);
    } catch (error) {
      result.replaceChildren(el("span", { className: "status" }, "No answer"), el("pre", {}, String(error)));
    }
  };
  return el("form", { onsubmit: send }, rows, el("button", { className: "main" }, "Send"), result);
}

function draw() {
  const groups = new Map();
  for (const [path, methods] of Object.entries(api.paths)) {
    for (const [method, op] of Object.entries(methods)) {
      const tag = op.tags?.[0] ?? "";
      if (!groups.has(tag)) groups.set(tag, []);
      groups.get(tag).push({ path, method, op });
    }
  }
  if (!groups.size) {
    main.replaceChildren(el("p", {}, "No routes yet. Handlers with #[get], #[post], … appear here by themselves."));
    return;
  }
  main.replaceChildren(...[...groups.values()].flat().map(({ path, method, op }) => route(path, method, op)));
  list.replaceChildren(...[...groups].flatMap(([tag, routes]) => [
    tag ? el("h2", {}, tag) : null,
    ...routes.map(({ path, method, op }) => el("a", { href: `#${op.operationId}`, title: op.summary ?? "" },
      el("span", { className: `method ${method}` }, method.toUpperCase()), el("span", {}, op.summary || path))),
  ]).filter(Boolean));
  if (location.hash) document.getElementById(decodeURIComponent(location.hash.slice(1)))?.scrollIntoView();
}

document.getElementById("find").addEventListener("input", (event) => {
  const wanted = event.target.value.trim().toLowerCase();
  const links = [...list.querySelectorAll("a")];
  for (const link of links) {
    const section = document.getElementById(link.getAttribute("href").slice(1));
    const hit = `${section.querySelector("h3").textContent} ${link.textContent}`.toLowerCase().includes(wanted);
    link.hidden = section.hidden = !hit;
    link.style.display = hit ? "" : "none";
  }
});

fetch("openapi.json").then((r) => r.json()).then((found) => { api = found; draw(); })
  .catch((error) => main.replaceChildren(el("p", {}, `The docs could not be loaded: ${error}`)));
