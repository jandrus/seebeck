//! Strictly read-only Model Context Protocol (JSON-RPC 2.0) adapter over `MonitorCore`.
//! It never exposes admin operations, password hashes, or Telegram and mailbox credentials.

use percent_encoding::percent_decode_str;
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use seebeck_protocol::{
    AlertList, AlertState, CompareHostsResult, Filesystem, FleetOverview, FleetSummary, HostDetail,
    HostDisks, HostInspection, MetricHistoryResponse, NvmeDrive, SensorSearchResult, tool_schema,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::client::MonitorClient;
use crate::core::MonitorCore;
use crate::fleet::{DeviceChoice, ReadScope};
use crate::rules::size;
use crate::storage::StorageError;
use crate::storage::history::metric_names;

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
/// Versions a client may name in the header after the handshake.
pub const MCP_KNOWN_VERSIONS: [&str; 2] = ["2025-03-26", MCP_PROTOCOL_VERSION];

const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;
const RESOURCE_NOT_FOUND: i32 = -32002;

struct RpcError {
    code: i32,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

type RpcResult = Result<Value, RpcError>;

/// Wraps a result for the request with this id.
fn answer(id: Value, result: RpcResult) -> Value {
    match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(e) => {
            let mut error = json!({ "code": e.code, "message": e.message });
            if let Some(data) = e.data {
                error["data"] = data;
            }
            json!({ "jsonrpc": "2.0", "id": id, "error": error })
        }
    }
}

enum Incoming<'a> {
    Request {
        id: Value,
        method: &'a str,
        params: Value,
    },
    /// Needs no answer.
    Notification,
    Invalid(Value),
}

fn read_message(message: &Value) -> Incoming<'_> {
    let id = message.get("id").filter(|id| !id.is_null()).cloned();
    match (message.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => Incoming::Request {
            id,
            method,
            params: message.get("params").cloned().unwrap_or_default(),
        },
        (Some(_), None) => Incoming::Notification,
        // An answer to a request. This server sends none, so it is ignored.
        (None, Some(_)) if message.get("result").or(message.get("error")).is_some() => {
            Incoming::Notification
        }
        (None, id) => Incoming::Invalid(answer(
            id.unwrap_or_default(),
            Err(RpcError::new(INVALID_REQUEST, "Not a JSON-RPC 2.0 request")),
        )),
    }
}

/// Answers the methods that need no fleet data.
fn answer_static(method: &str) -> RpcResult {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "subscribe": false, "listChanged": false }
            },
            "serverInfo": { "name": "seebeck", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "resources/list" => Ok(resources()),
        "resources/templates/list" => Ok(resource_templates()),
        _ => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        )),
    }
}

// ---------- Tools ----------

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ResponseFormat {
    #[default]
    Concise,
    Detailed,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FleetSummaryArgs {
    /// `concise` has a short line per host. `detailed` adds the full FleetSummary as `detail`.
    #[serde(default)]
    response_format: ResponseFormat,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Section {
    Cpu,
    Memory,
    Gpu,
    Disks,
    Alerts,
    Policy,
}

fn default_sections() -> Vec<Section> {
    vec![
        Section::Cpu,
        Section::Memory,
        Section::Gpu,
        Section::Disks,
        Section::Alerts,
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectHostArgs {
    /// Host name from get_fleet_summary.
    host: String,
    /// Parts to include. `policy` is the alert limits of this host, and of the devices that
    /// differ from it.
    #[serde(default = "default_sections")]
    sections: Vec<Section>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum StateFilter {
    #[default]
    Firing,
    Resolved,
    All,
}

fn default_alert_limit() -> usize {
    50
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListAlertsArgs {
    #[serde(default)]
    state: StateFilter,
    host: Option<String>,
    #[serde(default = "default_alert_limit")]
    #[schemars(range(min = 1, max = 200))]
    limit: usize,
}

fn default_window() -> String {
    "1h".into()
}

fn default_points() -> usize {
    60
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    host: String,
    metric: String,
    /// Position of the GPU, for gpu_* metrics. Not needed when the host has one GPU.
    gpu_index: Option<u32>,
    /// Identity of the GPU, which stays the same when positions change.
    gpu_id: Option<String>,
    /// Path, drive name or id, for disk_* and nvme_* metrics. Not needed when the host has
    /// only one.
    disk: Option<String>,
    /// Time window such as 15m, 1h, 6h, 24h or 7d.
    #[serde(default = "default_window")]
    window: String,
    #[serde(default = "default_points")]
    #[schemars(range(min = 1, max = 500))]
    max_points: usize,
}

fn default_compare_limit() -> usize {
    10
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CompareHostsArgs {
    metric: String,
    #[serde(default = "default_compare_limit")]
    #[schemars(range(min = 1, max = 50))]
    limit: usize,
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Vendor {
    Intel,
    Amd,
    Arm,
    Nvidia,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchSensorsArgs {
    vendor: Option<Vendor>,
    min_temp_c: Option<f64>,
    min_util_pct: Option<f64>,
    min_vram_pct: Option<f64>,
}

/// Input schema of a tool. It comes from the struct that parses the arguments, so the
/// two cannot disagree.
fn input_schema<T: JsonSchema>() -> Value {
    let mut schema = SchemaSettings::draft2020_12()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    if let Some(metric) = schema.pointer_mut("/properties/metric") {
        metric["enum"] = json!(metric_names());
    }
    schema
}

fn tool<A: JsonSchema, R: JsonSchema>(name: &str, title: &str, description: &str) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        },
        "inputSchema": input_schema::<A>(),
        "outputSchema": tool_schema::<R>()
    })
}

fn tools() -> Vec<Value> {
    vec![
        tool::<FleetSummaryArgs, FleetOverview>(
            "get_fleet_summary",
            "Get Fleet Summary",
            "Returns an anomaly-first summary of all monitored Linux hosts, GPUs, disks, and active \
             alerts. Start here. If fleet_status is unknown, the monitor itself is not working \
             and the readings are out of date.",
        ),
        tool::<InspectHostArgs, HostInspection>(
            "inspect_host",
            "Inspect Host Telemetry",
            "Returns CPU, memory, GPU, disk, sensor error, and active alert telemetry for a single \
             host. Disks are local file systems and NVMe drives; without `filesystems` or `nvme` \
             the host does not report them. Check status and data_age_sec: readings of an offline or stale host are old.",
        ),
        tool::<ListAlertsArgs, AlertList>(
            "list_alerts",
            "List Fleet Alerts",
            "Lists firing or resolved thermal, utilization, disk, offline, sensor-error, and \
             hardware-drop alerts. no_data means no fresh reading confirms or clears the alert.",
        ),
        tool::<HistoryArgs, MetricHistoryResponse>(
            "query_metric_history",
            "Query Metric History",
            "Returns min/avg/p95/max over all samples in the window and a series of time \
             buckets for a host, GPU or disk metric. Missing buckets are gaps in the data.",
        ),
        tool::<CompareHostsArgs, CompareHostsResult>(
            "compare_hosts",
            "Compare Hosts Leaderboard",
            "Ranks hosts, GPUs or disks across the fleet by a current reading, highest first. Hosts \
             that are not reporting are left out and named.",
        ),
        tool::<SearchSensorsArgs, SensorSearchResult>(
            "search_sensors",
            "Search Hardware Sensors",
            "Finds CPUs and GPUs by vendor, minimum temperature, utilization, or VRAM usage. \
             Hosts that are not reporting are left out and named.",
        ),
    ]
}

fn resources() -> Value {
    let resource = |uri: &str, name: &str, description: &str| {
        json!({
            "uri": uri,
            "name": name,
            "description": description,
            "mimeType": "application/json"
        })
    };
    json!({ "resources": [
        resource(
            "fleet://summary",
            "Fleet Summary",
            "Anomaly-first overview of all hosts, GPUs, disks, and active alerts.",
        ),
        resource("fleet://alerts/active", "Active Alerts", "Currently firing fleet alerts."),
        resource(
            "fleet://hosts",
            "Monitored Hosts",
            "List of configured hosts and rollup telemetry.",
        ),
    ]})
}

fn resource_templates() -> Value {
    let template = |uri: &str, name: &str, description: &str| {
        json!({
            "uriTemplate": uri,
            "name": name,
            "description": description,
            "mimeType": "application/json"
        })
    };
    json!({ "resourceTemplates": [
        template(
            "fleet://hosts/{host}",
            "Host Detail",
            "Full hardware telemetry, sensor errors, and active alerts for a host.",
        ),
        template(
            "fleet://hosts/{host}/alerts",
            "Host Alerts",
            "Alerts scoped to a specific host.",
        ),
    ]})
}

pub struct McpServer {
    core: Arc<MonitorCore>,
    scope: ReadScope,
}

impl McpServer {
    pub fn new(core: Arc<MonitorCore>, scope: ReadScope) -> Self {
        Self { core, scope }
    }

    /// Answers one JSON-RPC message. Notifications get no answer.
    pub fn handle(&self, message: &Value) -> Option<Value> {
        match read_message(message) {
            Incoming::Notification => None,
            Incoming::Invalid(error) => Some(error),
            Incoming::Request { id, method, params } => {
                let result = match method {
                    "tools/call" => self.call_tool(&params),
                    "resources/read" => self.read_resource(&params),
                    other => answer_static(other),
                };
                Some(answer(id, result))
            }
        }
    }

    fn call_tool(&self, params: &Value) -> RpcResult {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "Missing tool name"))?;
        let args = params.get("arguments").cloned().unwrap_or_default();
        let result = match name {
            "get_fleet_summary" => run(args, |a| self.get_fleet_summary(a)),
            "inspect_host" => run(args, |a| self.inspect_host(a)),
            "list_alerts" => run(args, |a| self.list_alerts(a)),
            "query_metric_history" => run(args, |a| self.query_metric_history(a)),
            "compare_hosts" => run(args, |a| self.compare_hosts(a)),
            "search_sensors" => run(args, |a| self.search_sensors(a)),
            _ => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("Unknown tool: {name}"),
                ));
            }
        };
        Ok(result.unwrap_or_else(|message| tool_error(&message)))
    }

    fn get_fleet_summary(&self, a: FleetSummaryArgs) -> ToolOutput<FleetOverview> {
        let detailed = a.response_format == ResponseFormat::Detailed;
        let overview = self.core.fleet_overview(self.scope, detailed)?;
        Ok((overview_text(&overview), overview))
    }

    fn inspect_host(&self, a: InspectHostArgs) -> ToolOutput<HostInspection> {
        let detail = match self.core.inspect_host(&a.host, self.scope) {
            Err(StorageError::NotFound(m)) => {
                let names = self.core.host_names()?;
                let names = match names.is_empty() {
                    true => "(none configured)".into(),
                    false => names.join(", "),
                };
                return Err(StorageError::NotFound(format!("{m}. Valid hosts: {names}")));
            }
            other => other?,
        };
        let text = host_text(&detail);
        Ok((text, inspection(detail, &a.sections)))
    }

    fn list_alerts(&self, a: ListAlertsArgs) -> ToolOutput<AlertList> {
        let state = match a.state {
            StateFilter::Firing => Some(AlertState::Firing),
            StateFilter::Resolved => Some(AlertState::Resolved),
            StateFilter::All => None,
        };
        let alerts = self
            .core
            .list_alerts(state, a.host.as_deref(), a.limit.min(200))?;
        let text = match alerts.is_empty() {
            true => "No matching alerts.".into(),
            false => lines(alerts.iter().map(|a| {
                let note = if a.no_data { " (no fresh data)" } else { "" };
                format!(
                    "[{}/{}] {}: {}{note}",
                    label(a.state),
                    label(a.severity),
                    a.host,
                    a.message
                )
            })),
        };
        Ok((text, AlertList { alerts }))
    }

    fn query_metric_history(&self, a: HistoryArgs) -> ToolOutput<MetricHistoryResponse> {
        let device = DeviceChoice {
            gpu_index: a.gpu_index,
            gpu_id: a.gpu_id.as_deref(),
            disk: a.disk.as_deref(),
        };
        let h = self.core.query_history(
            &a.host,
            &a.metric,
            device,
            &a.window,
            a.max_points.min(500),
        )?;
        let text = format!(
            "{} {} ({}): min={} avg={} p95={} max={} ({} samples)",
            h.host,
            h.metric,
            h.window,
            number(h.min, ""),
            number(h.avg, ""),
            number(h.p95, ""),
            number(h.max, ""),
            h.samples
        );
        Ok((text, h))
    }

    fn compare_hosts(&self, a: CompareHostsArgs) -> ToolOutput<CompareHostsResult> {
        let result = self.core.compare_hosts(&a.metric, a.limit.min(50))?;
        let mut text = lines(result.entries.iter().enumerate().map(|(i, e)| {
            let device = e.device.as_deref().unwrap_or("host");
            format!("{}. {} ({device}) = {:.1}", i + 1, e.host, e.value)
        }));
        text.push_str(&not_reporting(&result.hosts_not_reporting));
        Ok((text, result))
    }

    fn search_sensors(&self, a: SearchSensorsArgs) -> ToolOutput<SensorSearchResult> {
        let vendor = a.vendor.map(label);
        let result = self.core.search_sensors(
            vendor.as_deref(),
            a.min_temp_c,
            a.min_util_pct,
            a.min_vram_pct,
        )?;
        let mut text = format!("Found {} matching sensor(s).", result.matches.len());
        text.push_str(&not_reporting(&result.hosts_not_reporting));
        Ok((text, result))
    }

    fn read_resource(&self, params: &Value) -> RpcResult {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "Missing resource uri"))?;
        let payload = self.resource(uri).map_err(|e| match e {
            StorageError::NotFound(_) => RpcError {
                data: Some(json!({ "uri": uri })),
                ..RpcError::new(RESOURCE_NOT_FOUND, format!("Resource not found: {uri}"))
            },
            other => RpcError::new(INTERNAL_ERROR, other.to_string()),
        })?;
        Ok(json!({ "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": payload.to_string()
        }]}))
    }

    fn resource(&self, uri: &str) -> Result<Value, StorageError> {
        let not_found = || StorageError::NotFound(uri.to_string());
        let path = uri.strip_prefix("fleet://").ok_or_else(not_found)?;
        let parts: Vec<String> = path
            .split('/')
            .map(|p| percent_decode_str(p).decode_utf8_lossy().into_owned())
            .collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        Ok(match parts.as_slice() {
            ["summary"] => json!(self.core.fleet_summary(self.scope)?),
            ["alerts", "active"] => {
                json!(
                    self.core
                        .list_alerts(Some(AlertState::Firing), None, 1000)?
                )
            }
            ["hosts"] => json!(self.core.fleet_summary(self.scope)?.hosts),
            ["hosts", host] => json!(self.core.inspect_host(host, self.scope)?),
            ["hosts", host, "alerts"] => json!(self.core.list_alerts(None, Some(host), 100)?),
            _ => return Err(not_found()),
        })
    }
}

/// A short text for people and the structured result.
type ToolOutput<T> = Result<(String, T), StorageError>;

fn run<A: DeserializeOwned, T: Serialize>(
    args: Value,
    tool: impl FnOnce(A) -> ToolOutput<T>,
) -> Result<Value, String> {
    let args = if args.is_null() { json!({}) } else { args };
    let args = serde_json::from_value(args).map_err(|e| format!("Invalid arguments: {e}"))?;
    let (text, structured) = tool(args).map_err(|e| e.to_string())?;
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": false
    }))
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

fn inspection(d: HostDetail, sections: &[Section]) -> HostInspection {
    let has = |s: Section| sections.contains(&s);
    let (sensor_errors, unsupported, cpu, memory, gpus, (filesystems, nvme)) = match d.snapshot {
        Some(s) => (
            s.sensor_errors,
            s.unsupported,
            has(Section::Cpu).then_some(s.cpu),
            has(Section::Memory).then_some(s.memory),
            has(Section::Gpu).then_some(s.gpus),
            match has(Section::Disks) {
                true => (s.filesystems, s.nvme),
                false => (None, None),
            },
        ),
        None => Default::default(),
    };
    HostInspection {
        host: d.rollup.host,
        status: d.rollup.status,
        last_seen_at: d.rollup.last_seen_at,
        data_age_sec: d.rollup.data_age_sec,
        last_error: d.rollup.last_error,
        sensor_errors,
        unsupported,
        cpu,
        memory,
        gpus,
        filesystems,
        nvme,
        alerts: has(Section::Alerts).then_some(d.active_alerts),
        policy: d.alarms.filter(|_| has(Section::Policy)),
    }
}

// ---------- Text for people, also used by the CLI ----------

/// The wire name of an enum value, e.g. `critical`.
pub fn label<T: Serialize>(value: T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(s)) => s,
        _ => "unknown".into(),
    }
}

pub fn number(value: Option<f64>, unit: &str) -> String {
    value.map_or_else(|| "n/a".into(), |v| format!("{v:.1}{unit}"))
}

fn lines(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join("\n")
}

fn not_reporting(hosts: &[String]) -> String {
    match hosts.is_empty() {
        true => String::new(),
        false => format!("\nNot reporting, left out: {}", hosts.join(", ")),
    }
}

fn age(sec: Option<u64>) -> String {
    match sec {
        None => "no data yet".into(),
        Some(s) if s < 120 => format!("data {s}s old"),
        Some(s) if s < 7200 => format!("data {}m old", s / 60),
        Some(s) => format!("data {}h old", s / 3600),
    }
}

/// Renders a summary for people. The CLI prints this too.
pub fn summary_text(s: &FleetSummary) -> String {
    let mut out = vec![counts_text(s.fleet_status, &s.counts)];
    out.extend(s.problems.iter().map(|p| format!("Monitor: {}", p.message)));
    out.extend(s.anomalies.iter().map(anomaly_text));
    for h in &s.hosts {
        let note = match h.status.is_reporting() {
            true => String::new(),
            false => format!(" ({})", age(h.data_age_sec)),
        };
        out.push(format!(
            "  {:16} {:9} cpu={}/{} ram={} gpus={} max_gpu={} disk={} max_nvme={}{note}",
            h.host,
            label(h.status),
            number(h.cpu_temp_c, "°C"),
            number(h.cpu_pct, "%"),
            number(h.mem_pct, "%"),
            h.gpu_count,
            number(h.max_gpu_temp_c, "°C"),
            number(h.max_disk_used_pct, "%"),
            number(h.max_nvme_temp_c, "°C"),
        ));
    }
    out.join("\n")
}

fn overview_text(o: &FleetOverview) -> String {
    let mut out = vec![counts_text(o.fleet_status, &o.counts)];
    out.extend(o.problems.iter().map(|p| format!("Monitor: {}", p.message)));
    out.extend(o.anomalies.iter().map(anomaly_text));
    if o.anomalies_omitted > 0 {
        out.push(format!("  ({} more alerts)", o.anomalies_omitted));
    }
    out.join("\n")
}

fn counts_text(status: seebeck_protocol::FleetStatus, c: &seebeck_protocol::FleetCounts) -> String {
    let mut text = format!(
        "Fleet: {} | Hosts: {}/{} online | GPUs: {} ({} NVIDIA, {} AMD) | Alerts: {}",
        label(status),
        c.online_hosts,
        c.total_hosts,
        c.total_gpus,
        c.nvidia_gpus,
        c.amd_gpus,
        c.firing_alerts,
    );
    for (n, what) in [
        (c.offline_hosts, "offline"),
        (c.stale_hosts, "stale"),
        (c.pending_hosts, "pending"),
        (c.disabled_hosts, "disabled"),
        (c.silenced_alerts, "silenced alerts"),
        (c.sensor_errors, "sensor errors"),
    ] {
        if n > 0 {
            text.push_str(&format!(" | {n} {what}"));
        }
    }
    text
}

fn anomaly_text(a: &seebeck_protocol::AnomalyItem) -> String {
    let silenced = if a.silenced { " (silenced)" } else { "" };
    let no_data = if a.no_data { " (no fresh data)" } else { "" };
    format!(
        "  ! [{}] {}: {}{no_data}{silenced}",
        label(a.severity),
        a.host,
        a.message
    )
}

pub fn host_text(d: &HostDetail) -> String {
    let r = &d.rollup;
    let mut out = vec![format!(
        "{} [{}], {}",
        r.host,
        label(r.status),
        age(r.data_age_sec)
    )];
    if let Some(url) = &r.url {
        out.push(format!("  URL: {url}"));
    }
    if let Some(e) = &r.last_error {
        out.push(format!("  Last poll error: {e}"));
    }
    if let Some(s) = &d.snapshot {
        out.push(format!(
            "  CPU: {} | temp={} util={}",
            s.cpu.model,
            number(s.cpu.temp_c, "°C"),
            number(s.cpu.usage_pct, "%")
        ));
        out.push(format!("  RAM: {}", number(r.mem_pct, "%")));
        out.extend(s.gpus.iter().map(|g| {
            format!(
                "  GPU {}: {} | temp={} util={} vram={} power={}",
                g.index,
                g.model,
                number(g.temp_c, "°C"),
                number(g.util_pct, "%"),
                number(g.vram_pct, "%"),
                number(g.power_watts, "W")
            )
        }));
        let disks = s.filesystems.iter().flat_map(|s| &s.items);
        out.extend(disks.map(|f| format!("  Disk {}: {}", f.path, filesystem_text(f))));
        let drives = s.nvme.iter().flat_map(|s| &s.items);
        out.extend(drives.map(|d| format!("  NVMe {}: {}", d.name, drive_text(d))));
        out.extend(
            s.sensor_errors
                .iter()
                .map(|e| format!("  Sensor error [{}]: {}", e.code, e.message)),
        );
        out.extend(
            s.unsupported
                .iter()
                .map(|u| format!("  Not available: {} ({})", u.reading, u.reason)),
        );
    }
    out.extend(
        d.active_alerts
            .iter()
            .map(|a| format!("  ! [{}] {}", label(a.severity), a.message)),
    );
    out.join("\n")
}

fn filesystem_text(f: &Filesystem) -> String {
    let mut text = match (f.used_pct, f.free_bytes, f.total_bytes) {
        (Some(pct), Some(free), Some(total)) => format!(
            "{pct:.1}% full, {} free of {}, inodes {}",
            size(free),
            size(total),
            number(f.inodes_used_pct, "%")
        ),
        _ => "n/a".into(),
    };
    text.push_str(&format!(" ({}", f.fs_type));
    for (yes, note) in [(f.read_only, "read-only"), (f.removable, "removable")] {
        if yes {
            text.push_str(&format!(", {note}"));
        }
    }
    text + ")"
}

fn drive_text(d: &NvmeDrive) -> String {
    let limit = d.crit_c.map(|c| format!(" (critical at {c:.0}°C)"));
    format!(
        "{} | temp={}{}",
        d.model,
        number(d.temp_c, "°C"),
        limit.unwrap_or_default()
    )
}

pub fn disks_text(hosts: &[HostDisks]) -> String {
    let mut out = Vec::new();
    for h in hosts {
        out.push(format!("{} [{}]", h.host, label(h.status)));
        if h.filesystems.is_none() && h.nvme.is_none() {
            out.push("  not reported by this node".into());
        }
        let disks = h.filesystems.iter().flat_map(|s| &s.items);
        out.extend(disks.map(|f| format!("  {:24} {}", f.path, filesystem_text(f))));
        let drives = h.nvme.iter().flat_map(|s| &s.items);
        out.extend(drives.map(|d| format!("  {:24} {}", d.name, drive_text(d))));
        let incomplete = h.filesystems.as_ref().is_some_and(|s| !s.complete)
            || h.nvme.as_ref().is_some_and(|s| !s.complete);
        if incomplete {
            out.push("  (this list may not be complete)".into());
        }
    }
    out.join("\n")
}

// ---------- stdio ----------

/// Serves MCP on stdin and stdout. Anything that needs fleet data is passed on to the
/// running monitor, so this process never opens the database.
pub async fn run_stdio_server(client: &MonitorClient) -> Result<(), String> {
    let mut stdout = tokio::io::stdout();
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = input
        .next_line()
        .await
        .map_err(|e| format!("stdin read error: {e}"))?
    {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => proxy(client, &message).await,
            Err(e) => Some(answer(
                Value::Null,
                Err(RpcError::new(-32700, format!("Parse error: {e}"))),
            )),
        };
        if let Some(reply) = reply {
            stdout
                .write_all(format!("{reply}\n").as_bytes())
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

async fn proxy(client: &MonitorClient, message: &Value) -> Option<Value> {
    let (id, method) = match read_message(message) {
        Incoming::Notification => return None,
        Incoming::Invalid(error) => return Some(error),
        Incoming::Request { id, method, .. } => (id, method),
    };
    if !matches!(method, "tools/call" | "resources/read") {
        return Some(answer(id, answer_static(method)));
    }
    match client.mcp(message).await {
        Ok(reply) => Some(reply),
        // The model can read a tool error and tell the user what to do.
        Err(e) if method == "tools/call" => Some(answer(id, Ok(tool_error(&e.to_string())))),
        Err(e) => Some(answer(
            id,
            Err(RpcError::new(INTERNAL_ERROR, e.to_string())),
        )),
    }
}
