use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AlarmPolicy, AlertConditionKind, AlertEvent, AlertSeverity, CpuVendor, GpuMetrics, NodeSnapshot,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostStatus {
    Online,
    Degraded,
    Critical,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FleetStatus {
    Healthy,
    Degraded,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FleetCounts {
    pub total_hosts: usize,
    pub online_hosts: usize,
    pub offline_hosts: usize,
    pub total_gpus: usize,
    pub nvidia_gpus: usize,
    pub amd_gpus: usize,
    pub mixed_gpu_hosts: usize,
    pub firing_alerts: usize,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    pub message: String,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostRollup {
    pub id: i64,
    pub host: String,
    pub url: String,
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
    pub sensor_error_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrape_latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetSummary {
    pub schema_version: u32,
    pub generated_at: DateTime<Utc>,
    pub fleet_status: FleetStatus,
    pub counts: FleetCounts,
    pub anomalies: Vec<AnomalyItem>,
    pub hosts: Vec<HostRollup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FleetGpuEntry {
    pub host: String,
    pub host_status: HostStatus,
    #[serde(flatten)]
    pub gpu: GpuMetrics,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostDetail {
    pub rollup: HostRollup,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<NodeSnapshot>,
    pub active_alerts: Vec<AlertEvent>,
    pub effective_policy: AlarmPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryPoint {
    pub ts: DateTime<Utc>,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MetricHistoryResponse {
    pub host: String,
    pub metric: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_index: Option<u32>,
    pub window: String,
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
pub struct SensorMatch {
    pub host: String,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MonitorHealth {
    pub status: String,
    pub version: String,
    pub schema_version: u32,
    pub uptime_sec: u64,
    pub hosts_configured: usize,
    pub hosts_online: usize,
    pub alerts_firing: usize,
    pub db_size_bytes: u64,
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
    pub generated_at: DateTime<Utc>,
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
            generated_at: Utc::now(),
            data: Some(data),
            error: None,
        }
    }

    pub fn err(code: impl Into<String>, message: impl Into<String>, hint: Option<String>) -> Self {
        Self {
            ok: false,
            schema_version: crate::SCHEMA_VERSION,
            generated_at: Utc::now(),
            data: None,
            error: Some(CliError {
                code: code.into(),
                message: message.into(),
                hint,
            }),
        }
    }
}
