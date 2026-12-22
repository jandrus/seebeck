use axum::http::{Method, StatusCode};
use seebeck_protocol::{UserRole, wire_definitions};
use serde_json::{Value, json};

use super::access::{Web, signed_in};
use super::*;
use crate::fleet::ReadScope;
use crate::mcp::McpServer;
use crate::openapi::{documented_endpoints, openapi_document};

async fn busy_bench() -> Bench {
    let b = Bench::with_telegram();
    b.policy(|p| p.cpu_temp.for_sec = 0);
    b.add("rig-01");
    b.add("rig 02");
    b.fail("rig 02");
    b.run("rig-01", 30, |s| {
        s.cpu.temp_c = Some(99.0);
        s.sensor_errors = vec![sensor_error("nvml_read_error")];
    })
    .await;
    b
}

fn mcp(b: &Bench, method: &str, params: Value) -> Value {
    let request = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
    let answer = McpServer::new(b.core.clone(), ReadScope::LOCAL)
        .handle(&request)
        .unwrap();
    assert_eq!(answer["id"], 7);
    answer
}

fn call(b: &Bench, tool: &str, arguments: Value) -> Value {
    mcp(
        b,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    )["result"]
        .clone()
}

fn assert_valid(schema: &Value, value: &Value, what: &str) {
    let validator = jsonschema::draft202012::new(schema).unwrap_or_else(|e| panic!("{what}: {e}"));
    let errors: Vec<String> = validator
        .iter_errors(value)
        .map(|e| format!("{}: {e}", e.instance_path))
        .collect();
    assert_eq!(errors, Vec::<String>::new(), "{what}");
}

// SB-07
#[tokio::test]
async fn every_tool_result_matches_its_published_schema() {
    let b = busy_bench().await;
    let tools = mcp(&b, "tools/list", json!({}))["result"]["tools"].clone();
    assert_eq!(tools.as_array().unwrap().len(), 6);
    let calls = [
        ("get_fleet_summary", json!({})),
        (
            "get_fleet_summary",
            json!({ "response_format": "detailed" }),
        ),
        ("inspect_host", json!({ "host": "rig-01" })),
        (
            "inspect_host",
            json!({ "host": "rig-01", "sections": ["policy"] }),
        ),
        ("inspect_host", json!({ "host": "rig 02" })),
        ("list_alerts", json!({ "state": "all" })),
        (
            "query_metric_history",
            json!({ "host": "rig-01", "metric": "gpu_temp_c", "gpu_index": 1 }),
        ),
        ("compare_hosts", json!({ "metric": "gpu_power_watts" })),
        ("search_sensors", json!({ "vendor": "nvidia" })),
    ];
    for tool in tools.as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let mut tried = 0;
        for (_, arguments) in calls.iter().filter(|(n, _)| *n == name) {
            assert_valid(&tool["inputSchema"], arguments, name);
            let result = call(&b, name, arguments.clone());
            assert_eq!(result["isError"], false, "{name}: {result}");
            assert_valid(&tool["outputSchema"], &result["structuredContent"], name);
            tried += 1;
        }
        assert!(tried > 0, "{name} is not tested");
    }
}

// SB-33
#[tokio::test]
async fn mcp_arguments_are_honoured_or_refused() {
    let b = busy_bench().await;
    let r = call(
        &b,
        "inspect_host",
        json!({ "host": "rig-01", "sections": ["cpu"] }),
    );
    let found = r["structuredContent"].as_object().unwrap().clone();
    assert!(found.contains_key("cpu"));
    assert!(!found.contains_key("gpus") && !found.contains_key("memory"));

    let concise = call(&b, "get_fleet_summary", json!({}));
    assert!(concise["structuredContent"].get("detail").is_none());

    for (tool, arguments, says) in [
        ("inspect_host", json!({ "host": "nobody" }), "rig-01"),
        ("inspect_host", json!({}), "host"),
        ("list_alerts", json!({ "state": "foo" }), "firing"),
        ("list_alerts", json!({ "statee": "firing" }), "statee"),
        ("compare_hosts", json!({ "metric": "foo" }), "cpu_temp_c"),
        (
            "query_metric_history",
            json!({ "host": "rig-01", "metric": "gpu_temp_c" }),
            "gpu_index",
        ),
    ] {
        let r = call(&b, tool, arguments);
        assert_eq!(r["isError"], true);
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(says), "{tool}: {text}");
    }
}

#[tokio::test]
async fn mcp_resources_and_protocol_errors() {
    let b = busy_bench().await;
    let read = |uri: &str| mcp(&b, "resources/read", json!({ "uri": uri }));
    for uri in [
        "fleet://summary",
        "fleet://alerts/active",
        "fleet://hosts",
        "fleet://hosts/rig-01",
        "fleet://hosts/rig%2002/alerts",
    ] {
        let text = read(uri)["result"]["contents"][0]["text"].clone();
        let parsed: Value = serde_json::from_str(text.as_str().unwrap()).unwrap();
        assert!(!parsed.is_null(), "{uri}");
    }
    assert_eq!(read("fleet://hosts/nobody")["error"]["code"], -32002);
    assert_eq!(mcp(&b, "nope", json!({}))["error"]["code"], -32601);
    let server = McpServer::new(b.core.clone(), ReadScope::LOCAL);
    let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert!(server.handle(&note).is_none());
    assert_eq!(server.handle(&json!([])).unwrap()["error"]["code"], -32600);
}

#[tokio::test]
async fn no_output_contains_a_secret() {
    let b = busy_bench().await;
    let admin = signed_in(&b, "admin", UserRole::Admin, &[]).await;
    let mut seen = String::new();
    for (method, path) in documented_endpoints() {
        if method == "get" {
            let path = path.replace("{host}", "rig-01") + "?metric=cpu_pct";
            seen += &admin.get(&path).await.text;
        }
    }
    for uri in ["fleet://summary", "fleet://hosts/rig-01"] {
        seen += &mcp(&b, "resources/read", json!({ "uri": uri })).to_string();
    }
    assert!(seen.contains("rig-01"));
    assert!(!seen.contains("SUPER_SECRET"));
    assert!(!seen.contains("$argon2"));
}

// SB-07
#[tokio::test]
async fn the_openapi_document_is_complete_and_true() {
    let doc = openapi_document();
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    let mut refs = Vec::new();
    collect_refs(&doc, &mut refs);
    assert!(refs.len() > 50);
    for r in &refs {
        let name = r.strip_prefix("#/components/schemas/").expect(r);
        assert!(schemas.contains_key(name), "{r} leads nowhere");
    }

    let b = busy_bench().await;
    let admin = signed_in(&b, "admin", UserRole::Admin, &[]).await;
    for (method, path) in documented_endpoints() {
        if method == "get" {
            let url = path.replace("{host}", "rig-01") + "?metric=cpu_pct";
            let answer = admin.get(&url).await;
            assert_eq!(answer.status, StatusCode::OK, "{path}");
            let content = &doc["paths"][path]["get"]["responses"]["200"]["content"];
            // Point the schema at the document's own components.
            let mut schema = content["application/json"]["schema"].clone();
            schema["components"] = doc["components"].clone();
            assert_valid(&schema, &answer.json(), path);
        } else {
            // A route that does not exist is a 404 or 405 whatever the caller sends.
            let method = Method::from_bytes(method.to_uppercase().as_bytes()).unwrap();
            let url = path.replace("{host}", "rig-01").replace("{id}", "1");
            let anonymous = admin.anonymous();
            let status = anonymous
                .send(method, &url, Some(json!({})), &[])
                .await
                .status;
            assert!(
                status != StatusCode::NOT_FOUND && status != StatusCode::METHOD_NOT_ALLOWED,
                "{path}: {status}"
            );
        }
    }
    let _ = Web::new(&b);
}

fn collect_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                out.push(r.clone());
            }
            map.values().for_each(|v| collect_refs(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_refs(v, out)),
        _ => {}
    }
}

#[test]
fn every_wire_schema_compiles() {
    let defs = wire_definitions("/$defs");
    for name in defs.keys() {
        let schema = json!({ "$ref": format!("#/$defs/{name}"), "$defs": defs });
        jsonschema::draft202012::new(&schema).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[tokio::test]
async fn an_unknown_mcp_version_is_refused() {
    let web = Web::new(&Bench::new());
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    for (version, expected) in [
        ("2025-06-18", StatusCode::OK),
        ("2025-03-26", StatusCode::OK),
        ("1999-01-01", StatusCode::BAD_REQUEST),
    ] {
        let headers = [("mcp-protocol-version", version)];
        let answer = web
            .send(Method::POST, "/mcp", Some(ping.clone()), &headers)
            .await;
        assert_eq!(answer.status, expected, "{version}: {}", answer.text);
    }
}
