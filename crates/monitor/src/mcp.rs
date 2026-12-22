use schemars::schema_for;
use seebeck_protocol::{
    AlertEvent, AlertState, CompareHostEntry, FleetSummary, HostDetail, MetricHistoryResponse,
    SensorMatch,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::core::MonitorCore;

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// Thin, strictly read-only Model Context Protocol (JSON-RPC 2.0) adapter over `MonitorCore`.
/// Never exposes mutating admin operations, password hashes, or Telegram credentials.
pub struct McpServer {
    core: Arc<MonitorCore>,
}

impl McpServer {
    pub fn new(core: Arc<MonitorCore>) -> Self {
        Self { core }
    }

    pub fn handle_request(&self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications have no `id` and must not emit a response
        if id.is_none() || method.starts_with("notifications/") {
            return None;
        }
        let id = id.unwrap();

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "seebeck",
                    "version": env!("CARGO_PKG_VERSION")
                }
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.list_tools()),
            "tools/call" => self.call_tool(&params),
            "resources/list" => Ok(self.list_resources()),
            "resources/templates/list" => Ok(self.list_resource_templates()),
            "resources/read" => self.read_resource(&params),
            _ => Err((-32601, format!("Method not found: {method}"), None)),
        };

        Some(match result {
            Ok(res) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": res
            }),
            Err((code, message, data)) => {
                let mut err_obj = json!({ "code": code, "message": message });
                if let Some(d) = data {
                    err_obj["data"] = d;
                }
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": err_obj
                })
            }
        })
    }

    fn list_tools(&self) -> Value {
        let ro_annotations = json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        });

        json!({
            "tools": [
                {
                    "name": "get_fleet_summary",
                    "title": "Get Fleet Summary",
                    "description": "Returns an anomaly-first summary of all monitored Linux hosts, GPUs, and active alerts. Prefer concise mode first to minimize token usage.",
                    "annotations": ro_annotations,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "response_format": {
                                "type": "string",
                                "enum": ["concise", "detailed"],
                                "default": "concise",
                                "description": "concise omits per-host byte counts and hardware URLs; detailed returns full FleetSummary."
                            }
                        }
                    },
                    "outputSchema": schema_for!(FleetSummary)
                },
                {
                    "name": "inspect_host",
                    "title": "Inspect Host Telemetry",
                    "description": "Returns detailed CPU, memory, GPU, sensor error, and active alert telemetry for a single host.",
                    "annotations": ro_annotations,
                    "inputSchema": {
                        "type": "object",
                        "required": ["host"],
                        "properties": {
                            "host": { "type": "string", "description": "Configured hostname from get_fleet_summary." },
                            "sections": {
                                "type": "array",
                                "items": { "type": "string", "enum": ["cpu", "memory", "gpu", "alerts", "policy"] },
                                "description": "Optional subset of sections to include."
                            }
                        }
                    },
                    "outputSchema": schema_for!(HostDetail)
                },
                {
                    "name": "list_alerts",
                    "title": "List Fleet Alerts",
                    "description": "Lists firing or resolved thermal, utilization, offline, sensor-error, and hardware-drop alerts.",
                    "annotations": ro_annotations,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "state": { "type": "string", "enum": ["firing", "resolved", "all"], "default": "firing" },
                            "host": { "type": "string" },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 }
                        }
                    },
                    "outputSchema": {
                        "type": "object",
                        "properties": {
                            "alerts": { "type": "array", "items": schema_for!(AlertEvent) }
                        }
                    }
                },
                {
                    "name": "query_metric_history",
                    "title": "Query Metric History",
                    "description": "Returns min/avg/p95/max summary and downsampled time-series points for a host or GPU metric.",
                    "annotations": ro_annotations,
                    "inputSchema": {
                        "type": "object",
                        "required": ["host", "metric"],
                        "properties": {
                            "host": { "type": "string" },
                            "metric": {
                                "type": "string",
                                "enum": [
                                    "cpu_temp_c", "cpu_pct", "mem_pct", "latency_ms",
                                    "gpu_temp_c", "gpu_hotspot_temp_c", "gpu_util_pct",
                                    "gpu_vram_pct", "gpu_power_watts"
                                ]
                            },
                            "gpu_index": { "type": "integer", "minimum": 0 },
                            "window": { "type": "string", "default": "1h", "description": "Time window like 15m, 1h, 6h, 24h, 7d." },
                            "max_points": { "type": "integer", "minimum": 10, "maximum": 500, "default": 60 }
                        }
                    },
                    "outputSchema": schema_for!(MetricHistoryResponse)
                },
                {
                    "name": "compare_hosts",
                    "title": "Compare Hosts Leaderboard",
                    "description": "Ranks hosts or GPUs across the fleet by a chosen metric (descending) to find hotspots quickly.",
                    "annotations": ro_annotations,
                    "inputSchema": {
                        "type": "object",
                        "required": ["metric"],
                        "properties": {
                            "metric": {
                                "type": "string",
                                "enum": ["cpu_temp_c", "cpu_pct", "mem_pct", "gpu_temp_c", "gpu_util_pct", "gpu_vram_pct", "gpu_power_watts"]
                            },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 }
                        }
                    },
                    "outputSchema": {
                        "type": "object",
                        "properties": {
                            "entries": { "type": "array", "items": schema_for!(CompareHostEntry) }
                        }
                    }
                },
                {
                    "name": "search_sensors",
                    "title": "Search Hardware Sensors",
                    "description": "Filters CPU and GPU sensors across the entire fleet by vendor, minimum temperature, utilization, or VRAM usage.",
                    "annotations": ro_annotations,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "vendor": { "type": "string", "enum": ["intel", "amd", "nvidia"] },
                            "min_temp_c": { "type": "number" },
                            "min_util_pct": { "type": "number" },
                            "min_vram_pct": { "type": "number" }
                        }
                    },
                    "outputSchema": {
                        "type": "object",
                        "properties": {
                            "matches": { "type": "array", "items": schema_for!(SensorMatch) }
                        }
                    }
                }
            ]
        })
    }

    fn call_tool(&self, params: &Value) -> Result<Value, (i32, String, Option<Value>)> {
        let name = params.get("name").and_then(Value::as_str).ok_or((
            -32602,
            "Missing tool name".into(),
            None,
        ))?;
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        match name {
            "get_fleet_summary" => {
                let format = args
                    .get("response_format")
                    .and_then(Value::as_str)
                    .unwrap_or("concise");
                match self.core.fleet_summary() {
                    Ok(summary) => {
                        let text = render_fleet_text(&summary, format == "detailed");
                        Ok(tool_ok(text, serde_json::to_value(&summary).unwrap()))
                    }
                    Err(e) => Ok(tool_err(e.to_string())),
                }
            }
            "inspect_host" => {
                let Some(host) = args.get("host").and_then(Value::as_str) else {
                    return Ok(tool_err("Missing required argument: host".into()));
                };
                match self.core.inspect_host(host) {
                    Ok(detail) => {
                        let text = format!(
                            "Host {} ({:?}) | CPU={} temp={} util={} | RAM={} | GPUs={} | Active alerts={}",
                            detail.rollup.host,
                            detail.rollup.status,
                            detail.rollup.cpu_model.as_deref().unwrap_or("unknown"),
                            fmt_opt(detail.rollup.cpu_temp_c, "°C"),
                            fmt_opt(detail.rollup.cpu_pct, "%"),
                            fmt_opt(detail.rollup.mem_pct, "%"),
                            detail.rollup.gpu_count,
                            detail.active_alerts.len()
                        );
                        Ok(tool_ok(text, serde_json::to_value(&detail).unwrap()))
                    }
                    Err(e) => {
                        let valid_hosts: Vec<String> = self
                            .core
                            .fleet_summary()
                            .map(|s| s.hosts.into_iter().map(|h| h.host).collect())
                            .unwrap_or_default();
                        Ok(tool_err(format!(
                            "{e}. Valid hosts: {}",
                            if valid_hosts.is_empty() {
                                "(none configured)".into()
                            } else {
                                valid_hosts.join(", ")
                            }
                        )))
                    }
                }
            }
            "list_alerts" => {
                let state = match args
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("firing")
                {
                    "firing" => Some(AlertState::Firing),
                    "resolved" => Some(AlertState::Resolved),
                    _ => None,
                };
                let host = args.get("host").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                match self.core.list_alerts(state, host, limit) {
                    Ok(alerts) => {
                        let text = if alerts.is_empty() {
                            "No matching alerts.".into()
                        } else {
                            alerts
                                .iter()
                                .map(|a| {
                                    format!(
                                        "[{:?}/{:?}] {}: {}",
                                        a.state, a.severity, a.host, a.message
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        };
                        Ok(tool_ok(text, json!({ "alerts": alerts })))
                    }
                    Err(e) => Ok(tool_err(e.to_string())),
                }
            }
            "query_metric_history" => {
                let Some(host) = args.get("host").and_then(Value::as_str) else {
                    return Ok(tool_err("Missing required argument: host".into()));
                };
                let Some(metric) = args.get("metric").and_then(Value::as_str) else {
                    return Ok(tool_err("Missing required argument: metric".into()));
                };
                let gpu_index = args
                    .get("gpu_index")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let window = args.get("window").and_then(Value::as_str).unwrap_or("1h");
                let max_points =
                    args.get("max_points").and_then(Value::as_u64).unwrap_or(60) as usize;
                match self
                    .core
                    .query_history(host, metric, gpu_index, window, max_points)
                {
                    Ok(hist) => {
                        let text = format!(
                            "{host} {metric} ({window}): min={:?} avg={:?} p95={:?} max={:?} ({} points)",
                            hist.min,
                            hist.avg,
                            hist.p95,
                            hist.max,
                            hist.points.len()
                        );
                        Ok(tool_ok(text, serde_json::to_value(&hist).unwrap()))
                    }
                    Err(e) => Ok(tool_err(e.to_string())),
                }
            }
            "compare_hosts" => {
                let Some(metric) = args.get("metric").and_then(Value::as_str) else {
                    return Ok(tool_err("Missing required argument: metric".into()));
                };
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
                match self.core.compare_hosts(metric, limit) {
                    Ok(entries) => {
                        let text = entries
                            .iter()
                            .enumerate()
                            .map(|(i, e)| {
                                format!(
                                    "{}. {} ({}) = {:.1}",
                                    i + 1,
                                    e.host,
                                    e.device.as_deref().unwrap_or("host"),
                                    e.value
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        Ok(tool_ok(text, json!({ "entries": entries })))
                    }
                    Err(e) => Ok(tool_err(e.to_string())),
                }
            }
            "search_sensors" => {
                let vendor = args.get("vendor").and_then(Value::as_str);
                let min_temp_c = args.get("min_temp_c").and_then(Value::as_f64);
                let min_util_pct = args.get("min_util_pct").and_then(Value::as_f64);
                let min_vram_pct = args.get("min_vram_pct").and_then(Value::as_f64);
                match self
                    .core
                    .search_sensors(vendor, min_temp_c, min_util_pct, min_vram_pct)
                {
                    Ok(matches) => {
                        let text = format!("Found {} matching sensor(s).", matches.len());
                        Ok(tool_ok(text, json!({ "matches": matches })))
                    }
                    Err(e) => Ok(tool_err(e.to_string())),
                }
            }
            _ => Err((-32602, format!("Unknown tool: {name}"), None)),
        }
    }

    fn list_resources(&self) -> Value {
        json!({
            "resources": [
                {
                    "uri": "fleet://summary",
                    "name": "Fleet Summary",
                    "description": "Anomaly-first overview of all hosts, GPUs, and active alerts.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "fleet://alerts/active",
                    "name": "Active Alerts",
                    "description": "Currently firing fleet alerts.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "fleet://hosts",
                    "name": "Monitored Hosts",
                    "description": "List of configured hosts and rollup telemetry.",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    fn list_resource_templates(&self) -> Value {
        json!({
            "resourceTemplates": [
                {
                    "uriTemplate": "fleet://hosts/{host}",
                    "name": "Host Detail",
                    "description": "Full hardware telemetry, sensor errors, and active alerts for a host.",
                    "mimeType": "application/json"
                },
                {
                    "uriTemplate": "fleet://hosts/{host}/alerts",
                    "name": "Host Alerts",
                    "description": "Alerts scoped to a specific host.",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    fn read_resource(&self, params: &Value) -> Result<Value, (i32, String, Option<Value>)> {
        let uri = params.get("uri").and_then(Value::as_str).ok_or((
            -32602,
            "Missing resource uri".into(),
            None,
        ))?;

        let payload: Value = if uri == "fleet://summary" {
            serde_json::to_value(self.core.fleet_summary().map_err(internal_err)?).unwrap()
        } else if uri == "fleet://alerts/active" {
            serde_json::to_value(
                self.core
                    .list_alerts(Some(AlertState::Firing), None, 200)
                    .map_err(internal_err)?,
            )
            .unwrap()
        } else if uri == "fleet://hosts" {
            serde_json::to_value(self.core.fleet_summary().map_err(internal_err)?.hosts).unwrap()
        } else if let Some(rest) = uri.strip_prefix("fleet://hosts/") {
            if let Some(host) = rest.strip_suffix("/alerts") {
                serde_json::to_value(
                    self.core
                        .list_alerts(None, Some(host), 100)
                        .map_err(internal_err)?,
                )
                .unwrap()
            } else {
                let detail = self.core.inspect_host(rest).map_err(|_| {
                    (
                        -32002,
                        format!("Resource not found: {uri}"),
                        Some(json!({ "uri": uri })),
                    )
                })?;
                serde_json::to_value(detail).unwrap()
            }
        } else {
            return Err((
                -32002,
                format!("Resource not found: {uri}"),
                Some(json!({ "uri": uri })),
            ));
        };

        Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&payload).unwrap()
            }]
        }))
    }
}

pub async fn run_stdio_server(core: Arc<MonitorCore>) -> Result<(), String> {
    let server = McpServer::new(core);
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|e| format!("stdin read error: {e}"))?
    {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => server.handle_request(&req),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {e}") }
            })),
        };
        if let Some(resp) = response {
            let mut encoded = serde_json::to_string(&resp).unwrap();
            encoded.push('\n');
            stdout
                .write_all(encoded.as_bytes())
                .await
                .map_err(|e| format!("stdout write error: {e}"))?;
            stdout
                .flush()
                .await
                .map_err(|e| format!("stdout flush error: {e}"))?;
        }
    }
    Ok(())
}

fn tool_ok(text: String, structured: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": false
    })
}

fn tool_err(message: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

fn internal_err<E: std::fmt::Display>(e: E) -> (i32, String, Option<Value>) {
    (-32603, e.to_string(), None)
}

fn render_fleet_text(summary: &FleetSummary, detailed: bool) -> String {
    let mut lines = vec![format!(
        "Fleet: {:?} | Hosts: {}/{} online | GPUs: {} ({} NV, {} AMD) | Firing alerts: {} | Sensor errors: {}",
        summary.fleet_status,
        summary.counts.online_hosts,
        summary.counts.total_hosts,
        summary.counts.total_gpus,
        summary.counts.nvidia_gpus,
        summary.counts.amd_gpus,
        summary.counts.firing_alerts,
        summary.counts.sensor_errors,
    )];
    if !summary.anomalies.is_empty() {
        lines.push("Anomalies:".into());
        for a in &summary.anomalies {
            lines.push(format!("  - [{:?}] {}: {}", a.severity, a.host, a.message));
        }
    }
    for h in &summary.hosts {
        if detailed {
            lines.push(format!(
                "  * {} ({:?}) cpu={} temp={} util={} ram={} gpus={} max_gpu={} latency={}",
                h.host,
                h.status,
                h.cpu_model.as_deref().unwrap_or("n/a"),
                fmt_opt(h.cpu_temp_c, "°C"),
                fmt_opt(h.cpu_pct, "%"),
                fmt_opt(h.mem_pct, "%"),
                h.gpu_count,
                fmt_opt(h.max_gpu_temp_c, "°C"),
                h.scrape_latency_ms
                    .map(|v| format!("{v}ms"))
                    .unwrap_or_else(|| "n/a".into()),
            ));
        } else {
            lines.push(format!(
                "  * {} [{:?}] cpu={}/{} ram={} gpus={} max_gpu={}",
                h.host,
                h.status,
                fmt_opt(h.cpu_temp_c, "°C"),
                fmt_opt(h.cpu_pct, "%"),
                fmt_opt(h.mem_pct, "%"),
                h.gpu_count,
                fmt_opt(h.max_gpu_temp_c, "°C"),
            ));
        }
    }
    lines.join("\n")
}

fn fmt_opt(val: Option<f64>, unit: &str) -> String {
    val.map(|v| format!("{v:.1}{unit}"))
        .unwrap_or_else(|| "n/a".into())
}
