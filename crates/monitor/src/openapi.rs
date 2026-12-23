//! The OpenAPI document. Schemas come from the wire types in `seebeck-protocol`.

use seebeck_protocol::{request_definitions, wire_definitions};
use serde_json::{Map, Value, json};

const SCHEMAS: &str = "/components/schemas";

struct Endpoint {
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    /// Query parameters as name, type and whether it is required.
    query: &'static [(&'static str, &'static str, bool)],
    body: Option<&'static str>,
    status: &'static str,
    response: Option<&'static str>,
}

const fn read(
    path: &'static str,
    summary: &'static str,
    query: &'static [(&'static str, &'static str, bool)],
    response: &'static str,
) -> Endpoint {
    Endpoint {
        method: "get",
        path,
        summary,
        query,
        body: None,
        status: "200",
        response: Some(response),
    }
}

const fn write(
    method: &'static str,
    path: &'static str,
    summary: &'static str,
    body: Option<&'static str>,
    status: &'static str,
    response: Option<&'static str>,
) -> Endpoint {
    Endpoint {
        method,
        path,
        summary,
        query: &[],
        body,
        status,
        response,
    }
}

#[rustfmt::skip]
const ENDPOINTS: &[Endpoint] = &[
    read("/api/v1/health", "State of the monitor itself. Answers 503 when it is not monitoring", &[], "MonitorHealth"),
    read("/api/v1/summary", "Anomaly-first fleet summary", &[], "FleetSummary"),
    read("/api/v1/hosts", "Per-host readings and status", &[], "HostList"),
    read("/api/v1/hosts/{host}", "Everything known about one host", &[], "HostDetail"),
    read("/api/v1/hosts/{host}/history", "History of one metric in time buckets", &[
        ("metric", "string", true), ("gpu_index", "integer", false), ("gpu_id", "string", false),
        ("disk", "string", false),
        ("window", "string", false), ("points", "integer", false)], "MetricHistoryResponse"),
    read("/api/v1/gpus", "GPUs across the fleet", &[("host", "string", false), ("vendor", "string", false)], "GpuList"),
    read("/api/v1/disks", "Local file systems and NVMe drives of every host", &[("host", "string", false)], "DiskList"),
    read("/api/v1/alerts", "Alerts, firing first", &[
        ("state", "string", false), ("host", "string", false), ("limit", "integer", false)], "AlertList"),
    read("/api/v1/silences", "Active silences", &[], "SilenceList"),
    read("/api/v1/settings", "Settings the caller may manage, without secrets", &[], "MonitorSettingsView"),
    read("/api/v1/auth/status", "Who is signed in", &[], "AuthStatus"),
    read("/api/v1/users", "User accounts", &[], "UserList"),
    write("post", "/api/v1/auth/bootstrap", "Create the first administrator with the setup code", Some("BootstrapAdminRequest"), "201", Some("UserView")),
    write("post", "/api/v1/auth/login", "Sign in", Some("LoginRequest"), "200", Some("UserView")),
    write("post", "/api/v1/auth/logout", "Sign out", None, "200", None),
    write("post", "/api/v1/auth/password", "Change your own password", Some("ChangePasswordRequest"), "204", None),
    write("post", "/api/v1/silences", "Silence alerts for a while", Some("CreateSilenceRequest"), "201", Some("SilenceRecord")),
    write("delete", "/api/v1/silences/{id}", "End a silence", None, "204", None),
    write("put", "/api/v1/settings/access", "Change who may view the dashboard", Some("AccessSettings"), "200", Some("AccessSettings")),
    write("put", "/api/v1/settings/alarms", "Change the fleet-wide alarm policy", Some("AlarmPolicy"), "200", Some("AlarmPolicy")),
    write("put", "/api/v1/settings/hosts/{host}/alarms", "Set how one host differs from the fleet-wide policy", Some("AlarmPolicyOverride"), "204", None),
    write("delete", "/api/v1/settings/hosts/{host}/alarms", "Make a host follow the fleet-wide policy again", None, "204", None),
    write("put", "/api/v1/settings/telegram", "Change Telegram settings", Some("TelegramSettingsUpdate"), "200", Some("TelegramSettingsView")),
    write("post", "/api/v1/settings/telegram/test", "Send a test message", None, "200", None),
    write("put", "/api/v1/settings/email", "Change the mailbox that alerts are sent through", Some("EmailSettingsUpdate"), "200", Some("EmailSettingsView")),
    write("post", "/api/v1/settings/email/test", "Send a test email", None, "200", None),
    write("post", "/api/v1/nodes", "Add a node", Some("NodeConfigUpsert"), "201", Some("NodeConfigEntry")),
    write("post", "/api/v1/nodes/probe", "Try to read a node without adding it", Some("ProbeNodeRequest"), "200", Some("ProbeNodeResponse")),
    write("put", "/api/v1/nodes/{id}", "Change, rename or disable a node", Some("NodeConfigUpsert"), "200", Some("NodeConfigEntry")),
    write("delete", "/api/v1/nodes/{id}", "Delete a node with its history", None, "204", None),
    write("post", "/api/v1/nodes/{id}/reset-baseline", "Accept the hardware a node has now", None, "204", None),
    write("post", "/api/v1/users", "Create a user", Some("CreateUserRequest"), "201", Some("UserView")),
    write("put", "/api/v1/users/{id}", "Change a user or reset their password", Some("UpdateUserRequest"), "200", Some("UserView")),
    write("delete", "/api/v1/users/{id}", "Delete a user", None, "204", None),
];

pub fn openapi_document() -> Value {
    let mut schemas = wire_definitions(SCHEMAS);
    let requests = merge_requests(&mut schemas);
    schemas.insert(
        "Error".into(),
        json!({
            "type": "object",
            "required": ["ok", "error"],
            "properties": {
                "ok": { "const": false },
                "error": { "$ref": "#/components/schemas/CliError" }
            }
        }),
    );

    let mut paths = Map::new();
    for e in ENDPOINTS {
        let mut operation = json!({
            "summary": e.summary,
            "responses": {
                e.status: { "description": e.summary },
                "default": {
                    "description": "Error",
                    "content": json_content("Error"),
                }
            }
        });
        if let Some(name) = e.response {
            operation["responses"][e.status]["content"] = json_content(name);
        }
        if let Some(name) = e.body {
            let name = requests.iter().find(|(from, _)| from == name);
            let name = name.map_or(e.body.unwrap_or_default(), |(_, to)| to);
            operation["requestBody"] = json!({ "required": true, "content": json_content(name) });
        }
        let parameters = parameters(e);
        if !parameters.is_empty() {
            operation["parameters"] = Value::Array(parameters);
        }
        paths
            .entry(e.path)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("created as an object")
            .insert(e.method.into(), operation);
    }

    json!({
        "openapi": "3.1.1",
        "info": {
            "title": "Seebeck Monitor API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Fleet hardware monitoring API for humans and AI agents."
        },
        "paths": paths,
        "components": { "schemas": schemas }
    })
}

/// Adds the request schemas. A type that is both sent and received can have two forms,
/// because a request may leave fields out. The request form is then renamed.
fn merge_requests(schemas: &mut Map<String, Value>) -> Vec<(String, String)> {
    let requests = request_definitions(SCHEMAS);
    let renamed: Vec<(String, String)> = requests
        .iter()
        .filter(|(name, schema)| schemas.get(*name).is_some_and(|s| s != *schema))
        .map(|(name, _)| (name.clone(), format!("{name}Input")))
        .collect();
    let mut text = Value::Object(requests).to_string();
    for (from, to) in &renamed {
        text = text.replace(
            &format!("\"#{SCHEMAS}/{from}\""),
            &format!("\"#{SCHEMAS}/{to}\""),
        );
    }
    let requests: Map<String, Value> =
        serde_json::from_str(&text).expect("replacing names keeps the JSON valid");
    for (name, schema) in requests {
        let to = renamed.iter().find(|(from, _)| *from == name);
        schemas.insert(to.map_or(name, |(_, to)| to.clone()), schema);
    }
    renamed
}

fn json_content(schema: &str) -> Value {
    json!({ "application/json": { "schema": { "$ref": format!("#{SCHEMAS}/{schema}") } } })
}

fn parameters(e: &Endpoint) -> Vec<Value> {
    let in_path = e.path.split('/').filter_map(|part| {
        let name = part.strip_prefix('{')?.strip_suffix('}')?;
        let kind = if name == "id" { "integer" } else { "string" };
        Some(json!({ "name": name, "in": "path", "required": true, "schema": { "type": kind } }))
    });
    let in_query = e.query.iter().map(|(name, kind, required)| {
        json!({ "name": name, "in": "query", "required": required, "schema": { "type": kind } })
    });
    in_path.chain(in_query).collect()
}

#[cfg(test)]
pub fn documented_endpoints() -> impl Iterator<Item = (&'static str, &'static str)> {
    ENDPOINTS.iter().map(|e| (e.method, e.path))
}
