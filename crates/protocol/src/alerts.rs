use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::schema::DateTime;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Warning,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertState {
    Firing,
    Resolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertConditionKind {
    CpuTemp,
    GpuTemp,
    GpuHotspotTemp,
    CpuUsage,
    CpuUsageIdle,
    MemoryUsage,
    GpuUsageHigh,
    GpuUsageIdle,
    GpuVramUsage,
    DiskSpace,
    DiskInodes,
    /// A file system that was there before is not mounted any more.
    DiskNotMounted,
    NvmeTemp,
    HostOffline,
    SensorError,
    HardwareDropped,
    StaleTelemetry,
    ClockSkew,
}

/// Why an incident closed. Only `recovered` means a fresh reading was back to normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertResolution {
    Recovered,
    RuleDisabled,
    HostDisabled,
    DeviceRemoved,
}

impl AlertConditionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CpuTemp => "cpu_temp",
            Self::GpuTemp => "gpu_temp",
            Self::GpuHotspotTemp => "gpu_hotspot_temp",
            Self::CpuUsage => "cpu_usage",
            Self::CpuUsageIdle => "cpu_usage_idle",
            Self::MemoryUsage => "memory_usage",
            Self::GpuUsageHigh => "gpu_usage_high",
            Self::GpuUsageIdle => "gpu_usage_idle",
            Self::GpuVramUsage => "gpu_vram_usage",
            Self::DiskSpace => "disk_space",
            Self::DiskInodes => "disk_inodes",
            Self::DiskNotMounted => "disk_not_mounted",
            Self::NvmeTemp => "nvme_temp",
            Self::HostOffline => "host_offline",
            Self::SensorError => "sensor_error",
            Self::HardwareDropped => "hardware_dropped",
            Self::StaleTelemetry => "stale_telemetry",
            Self::ClockSkew => "clock_skew",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AlertEvent {
    pub id: i64,
    pub fingerprint: String,
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Stays the same when names and positions change. The history takes it as `gpu_id` or
    /// `disk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub kind: AlertConditionKind,
    pub severity: AlertSeverity,
    pub state: AlertState,
    pub metric: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    pub message: String,
    #[schemars(with = "DateTime")]
    pub started_at: Timestamp,
    /// When a fresh reading last confirmed this condition.
    #[schemars(with = "DateTime")]
    pub last_seen_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<DateTime>")]
    pub resolved_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<AlertResolution>,
    /// Still firing, but no fresh reading confirms or clears it.
    pub no_data: bool,
    pub silenced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AlertList {
    pub alerts: Vec<AlertEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SilenceRecord {
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<AlertConditionKind>,
    pub reason: String,
    pub created_by: String,
    #[schemars(with = "DateTime")]
    pub starts_at: Timestamp,
    #[schemars(with = "DateTime")]
    pub ends_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SilenceList {
    pub silences: Vec<SilenceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateSilenceRequest {
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub kind: Option<AlertConditionKind>,
    pub reason: String,
    pub duration_minutes: u32,
}
