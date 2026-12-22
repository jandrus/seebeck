//! Generates `web/src/protocol.gen.ts` from the wire types, and fails when the
//! committed file is out of date. To update it:
//!
//! ```sh
//! UPDATE_WEB_TYPES=1 cargo test -p seebeck-protocol --test web_types
//! ```

use seebeck_protocol::{request_definitions, wire_definitions};
use serde_json::Value;
use std::fmt::Write;
use std::path::PathBuf;

fn ts_type(schema: &Value) -> String {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        return r.rsplit('/').next().unwrap().to_string();
    }
    if let Some(c) = schema.get("const") {
        return c.to_string();
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return join(values.iter().map(Value::to_string));
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(options) = schema.get(key).and_then(Value::as_array) {
            return join(options.iter().map(ts_type));
        }
    }
    match schema.get("type") {
        Some(Value::Array(types)) => join(types.iter().map(|t| {
            let mut one = schema.clone();
            one["type"] = t.clone();
            ts_type(&one)
        })),
        Some(Value::String(t)) => match t.as_str() {
            "integer" | "number" => "number".into(),
            "array" => {
                let item = ts_type(&schema["items"]);
                if item.contains('|') {
                    format!("({item})[]")
                } else {
                    format!("{item}[]")
                }
            }
            "string" | "boolean" | "null" => t.clone(),
            other => panic!("unhandled schema type {other}: {schema}"),
        },
        _ => panic!("unhandled schema: {schema}"),
    }
}

fn join(parts: impl Iterator<Item = String>) -> String {
    let mut seen: Vec<String> = Vec::new();
    for p in parts {
        if !seen.contains(&p) {
            seen.push(p);
        }
    }
    seen.join(" | ")
}

fn doc(out: &mut String, indent: &str, schema: &Value) {
    if let Some(text) = schema.get("description").and_then(Value::as_str) {
        let text = text
            .replace("*/", "*\\/")
            .replace('\n', &format!("\n{indent} * "));
        writeln!(out, "{indent}/** {text} */").unwrap();
    }
}

fn render() -> String {
    let mut out = String::from(
        "// Generated from crates/protocol. Do not edit.\n\
         // Update: UPDATE_WEB_TYPES=1 cargo test -p seebeck-protocol --test web_types\n",
    );
    let mut defs = request_definitions("/$defs");
    defs.extend(wire_definitions("/$defs"));
    let mut names: Vec<&String> = defs.keys().collect();
    names.sort();
    for name in names {
        let schema = &defs[name];
        out.push('\n');
        doc(&mut out, "", schema);
        let Some(props) = schema.get("properties").and_then(Value::as_object) else {
            writeln!(out, "export type {name} = {};", ts_type(schema)).unwrap();
            continue;
        };
        assert!(schema.get("allOf").is_none(), "{name} uses allOf");
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        writeln!(out, "export interface {name} {{").unwrap();
        for (field, s) in props {
            doc(&mut out, "  ", s);
            let optional = if required.contains(&field.as_str()) {
                ""
            } else {
                "?"
            };
            writeln!(out, "  {field}{optional}: {};", ts_type(s)).unwrap();
        }
        out.push_str("}\n");
    }
    out
}

#[test]
fn the_committed_web_types_match_the_protocol() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/src/protocol.gen.ts");
    let expected = render();
    if std::env::var_os("UPDATE_WEB_TYPES").is_some() {
        std::fs::write(&path, &expected).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == expected,
        "web/src/protocol.gen.ts is out of date. Run: \
         UPDATE_WEB_TYPES=1 cargo test -p seebeck-protocol --test web_types"
    );
}
