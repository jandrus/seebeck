use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::schema::DateTime;

use crate::{
    AlertConditionKind, AlertEvent, AlertSeverity, CpuMetrics, CpuVendor, FilesystemScan,
    GpuMetrics, HostAlarms, MemoryMetrics, NodeSnapshot, NvmeScan, SensorError, UnsupportedReading,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostStatus {
    /// Reporting, with no active alert.
    Online,
    /// Reporting, with an active warning.
    Degraded,
    /// Reporting, with an active critical alert.
    Critical,
    /// Polls are failing.
    Offline,
    /// The last readings are too old to describe the host now.
    Stale,
    /// Added, but not polled successfully yet.
    Pending,
    /// Not monitored.
    Disabled,
}

impl HostStatus {
    /// True when the host's latest readings describe it now.
    pub fn is_reporting(self) -> bool {
        matches!(self, Self::Online | Self::Degraded | Self::Critical)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FleetStatus {
    Healthy,
    Degraded,
    Critical,
    /// Nothing can be said: polling has stopped, or no host is monitored.
    Unknown,
}

/// Something wrong with the monitor itself rather than with a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MonitorProblem {
    /// Stable code, e.g. "polling_stopped", "storage_write_failed", "notifications_failing".
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct FleetCounts {
    /// Enabled hosts. Disabled hosts are counted only in `disabled_hosts`.
    pub total_hosts: usize,
    /// Hosts whose latest readings are current, whatever their alerts.
    pub online_hosts: usize,
    pub offline_hosts: usize,
    pub stale_hosts: usize,
    pub pending_hosts: usize,
    pub disabled_hosts: usize,
    pub total_gpus: usize,
    pub nvidia_gpus: usize,
    pub amd_gpus: usize,
    pub mixed_gpu_hosts: usize,
    /// Firing alerts that are not silenced.
    pub firing_alerts: usize,
    pub silenced_alerts: usize,
    pub sensor_errors: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnomalyItem {
    pub host: String,
    pub severity: AlertSeverity,
    pub kind: AlertConditionKind,
    pub metric: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Stays the same when names and positions change. The history takes it as `gpu_id` or
    /// `disk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    pub message: String,
    #[schemars(with = "DateTime")]
    pub since: Timestamp,
    pub no_data: bool,
    pub silenced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostRollup {
    pub id: i64,
    pub host: String,
    /// Present only for callers who may manage nodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub status: HostStatus,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_vendor: Option<CpuVendor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_total_bytes: Option<u64>,
    pub gpu_count: usize,
    pub nvidia_gpu_count: usize,
    pub amd_gpu_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_gpu_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_gpu_util_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_vram_pct: Option<f64>,
    /// Of the file systems that are not removable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_disk_used_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_nvme_temp_c: Option<f64>,
    pub sensor_error_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrape_latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub last_seen_at: Option<Timestamp>,
    /// Age of these readings: seconds since the host last sent a new one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_age_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostList {
    pub hosts: Vec<HostRollup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetSummary {
    pub schema_version: u32,
    #[schemars(with = "DateTime")]
    pub generated_at: Timestamp,
    pub fleet_status: FleetStatus,
    #[serde(default)]
    pub problems: Vec<MonitorProblem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub last_poll_completed_at: Option<Timestamp>,
    pub counts: FleetCounts,
    /// Every firing alert, critical first. Silenced ones come last and do not affect `fleet_status`.
    pub anomalies: Vec<AnomalyItem>,
    pub hosts: Vec<HostRollup>,
}

/// One host in [`FleetOverview`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostBrief {
    pub host: String,
    pub status: HostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem_pct: Option<f64>,
    pub gpu_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_gpu_temp_c: Option<f64>,
    /// Of the file systems that are not removable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_disk_used_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_nvme_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_age_sec: Option<u64>,
}

/// Result of the MCP tool `get_fleet_summary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetOverview {
    pub fleet_status: FleetStatus,
    pub problems: Vec<MonitorProblem>,
    pub counts: FleetCounts,
    pub anomalies: Vec<AnomalyItem>,
    /// Anomalies left out of the concise form. Use `list_alerts` to read them.
    pub anomalies_omitted: usize,
    pub hosts: Vec<HostBrief>,
    /// The full summary, only for `response_format: "detailed"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<FleetSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetGpuEntry {
    pub host: String,
    pub host_status: HostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub last_seen_at: Option<Timestamp>,
    /// Stays the same when the position changes. Alerts, limits and history use it.
    #[serde(default)]
    pub gpu_id: String,
    #[serde(flatten)]
    pub gpu: GpuMetrics,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GpuList {
    pub gpus: Vec<FleetGpuEntry>,
}

/// The local disks of one host. A part that is absent is not known, for example because the
/// node is older. It does not mean that there are none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostDisks {
    pub host: String,
    pub status: HostStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystems: Option<FilesystemScan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvme: Option<NvmeScan>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DiskList {
    pub hosts: Vec<HostDisks>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostDetail {
    pub rollup: HostRollup,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<NodeSnapshot>,
    pub active_alerts: Vec<AlertEvent>,
    /// Present only for callers who may manage alarms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alarms: Option<HostAlarms>,
}

/// Result of the MCP tool `inspect_host`. Sections that were not asked for are absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostInspection {
    pub host: String,
    pub status: HostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub last_seen_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_age_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub sensor_errors: Vec<SensorError>,
    pub unsupported: Vec<UnsupportedReading>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<CpuMetrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryMetrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpus: Option<Vec<GpuMetrics>>,
    /// Also absent when the node does not report file systems.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystems: Option<FilesystemScan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nvme: Option<NvmeScan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alerts: Option<Vec<AlertEvent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<HostAlarms>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryPoint {
    #[schemars(with = "DateTime")]
    pub ts: Timestamp,
    /// Average over the bucket.
    pub value: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MetricHistoryResponse {
    pub host: String,
    pub metric: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_id: Option<String>,
    /// Path of the file system or name of the drive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
    pub window: String,
    /// Width of each point. Buckets without samples are left out, so gaps are visible.
    pub bucket_sec: u64,
    /// Raw samples in the window. `min`, `avg`, `p95` and `max` are computed from these.
    pub samples: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p95: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub points: Vec<HistoryPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CompareHostEntry {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub metric: String,
    pub value: f64,
    pub status: HostStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CompareHostsResult {
    pub entries: Vec<CompareHostEntry>,
    /// Hosts left out because they are not reporting current readings.
    pub hosts_not_reporting: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SensorMatch {
    pub host: String,
    pub host_status: HostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub last_seen_at: Option<Timestamp>,
    pub sensor_type: String,
    pub device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub util_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SensorSearchResult {
    pub matches: Vec<SensorMatch>,
    /// Hosts left out because they are not reporting current readings.
    pub hosts_not_reporting: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MonitorHealth {
    /// "ok", "degraded" (running with a problem) or "failing" (not monitoring).
    pub status: String,
    pub problems: Vec<MonitorProblem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub last_poll_completed_at: Option<Timestamp>,
    /// Notifications waiting to be delivered.
    pub notifications_pending: usize,
    pub version: String,
    pub schema_version: u32,
    pub uptime_sec: u64,
    pub hosts_configured: usize,
    pub hosts_online: usize,
    pub alerts_firing: usize,
    pub db_size_bytes: u64,
    /// How many days of readings are kept.
    #[serde(default)]
    pub history_days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CliError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CliEnvelope<T> {
    pub ok: bool,
    pub schema_version: u32,
    #[schemars(with = "DateTime")]
    pub generated_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CliError>,
}

impl<T> CliEnvelope<T> {
    pub fn ok(data: T) -> Self {
        Self {
            ok: true,
            schema_version: crate::SCHEMA_VERSION,
            generated_at: Timestamp::now(),
            data: Some(data),
            error: None,
        }
    }

    pub fn err(code: impl Into<String>, message: impl Into<String>, hint: Option<String>) -> Self {
        Self {
            ok: false,
            schema_version: crate::SCHEMA_VERSION,
            generated_at: Timestamp::now(),
            data: None,
            error: Some(CliError {
                code: code.into(),
                message: message.into(),
                hint,
            }),
        }
    }
}
