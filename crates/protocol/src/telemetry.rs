use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::schema::DateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CpuVendor {
    Intel,
    Amd,
    Arm,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GpuPowerState {
    Active,
    Suspended,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SensorError {
    /// Subsystem where the error occurred (e.g. "hwmon", "amd_drm", "nvml", "procfs").
    pub component: String,
    /// Stable machine-readable error code (e.g. "nvml_init_failed", "hwmon_read_error").
    pub code: String,
    /// Specific device or sensor path, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// A reading this hardware or driver cannot supply. This is a capability, not a fault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnsupportedReading {
    /// Name of the missing reading (e.g. "cpu.temp_c", "gpu").
    pub reading: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TempSensorReading {
    pub chip: String,
    pub label: String,
    pub temp_c: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crit_c: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CpuMetrics {
    pub model: String,
    pub vendor: CpuVendor,
    pub logical_cores: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_cores: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_source: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensors: Vec<TempSensorReading>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryMetrics {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub usage_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GpuMetrics {
    pub index: u32,
    pub vendor: GpuVendor,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pci_bus_id: Option<String>,
    pub power_state: GpuPowerState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotspot_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub util_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_pct: Option<f64>,
}

impl GpuMetrics {
    /// Identity that survives renumbering when another GPU disappears.
    /// `index` is only a display position.
    pub fn stable_id(&self) -> String {
        match (&self.uuid, &self.pci_bus_id) {
            (Some(uuid), _) => uuid.clone(),
            (None, Some(pci)) => format!("pci:{pci}"),
            (None, None) => format!("index:{}", self.index),
        }
    }

    /// The same device with every measurement removed.
    pub fn without_readings(mut self) -> Self {
        self.temp_c = None;
        self.hotspot_temp_c = None;
        self.memory_temp_c = None;
        self.util_pct = None;
        self.vram_used_bytes = None;
        self.vram_total_bytes = None;
        self.vram_pct = None;
        self.power_watts = None;
        self.fan_pct = None;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeSnapshot {
    pub schema_version: u32,
    pub node_version: String,
    pub hostname: String,
    pub os_pretty: String,
    pub kernel: String,
    pub uptime_sec: u64,
    /// Node clock when the newest reading was taken. It stops advancing if sampling stops.
    #[schemars(with = "DateTime")]
    pub collected_at: Timestamp,
    /// How often this node samples its sensors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_interval_sec: Option<u64>,
    pub cpu: CpuMetrics,
    pub memory: MemoryMetrics,
    pub gpus: Vec<GpuMetrics>,
    /// Reads that should have worked and failed.
    #[serde(default)]
    pub sensor_errors: Vec<SensorError>,
    /// Readings this machine cannot supply.
    #[serde(default)]
    pub unsupported: Vec<UnsupportedReading>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeSummary {
    pub schema_version: u32,
    pub hostname: String,
    #[schemars(with = "DateTime")]
    pub collected_at: Timestamp,
    pub cpu_model: String,
    pub cpu_vendor: CpuVendor,
    pub cpu_usage_pct: Option<f64>,
    pub cpu_temp_c: Option<f64>,
    pub mem_usage_pct: f64,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub gpu_count: usize,
    pub max_gpu_temp_c: Option<f64>,
    pub max_gpu_util_pct: Option<f64>,
    pub max_vram_pct: Option<f64>,
    pub sensor_error_count: usize,
}

impl From<&NodeSnapshot> for NodeSummary {
    fn from(s: &NodeSnapshot) -> Self {
        let max_gpu_temp_c = s.gpus.iter().filter_map(|g| g.temp_c).reduce(f64::max);
        let max_gpu_util_pct = s.gpus.iter().filter_map(|g| g.util_pct).reduce(f64::max);
        let max_vram_pct = s.gpus.iter().filter_map(|g| g.vram_pct).reduce(f64::max);

        Self {
            schema_version: s.schema_version,
            hostname: s.hostname.clone(),
            collected_at: s.collected_at,
            cpu_model: s.cpu.model.clone(),
            cpu_vendor: s.cpu.vendor,
            cpu_usage_pct: s.cpu.usage_pct,
            cpu_temp_c: s.cpu.temp_c,
            mem_usage_pct: s.memory.usage_pct,
            mem_used_bytes: s.memory.used_bytes,
            mem_total_bytes: s.memory.total_bytes,
            gpu_count: s.gpus.len(),
            max_gpu_temp_c,
            max_gpu_util_pct,
            max_vram_pct,
            sensor_error_count: s.sensor_errors.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeHealth {
    /// "starting", "ok", "degraded" (a GPU source stalled) or "stalled".
    pub status: String,
    pub version: String,
    pub ready: bool,
    pub hostname: String,
    pub uptime_sec: u64,
    #[schemars(with = "Option<DateTime>")]
    pub last_collected_at: Option<Timestamp>,
    pub snapshot_age_sec: Option<u64>,
    pub sensor_error_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DoctorReport {
    pub ok: bool,
    pub component: String,
    pub version: String,
    pub checks: Vec<DoctorCheck>,
}
