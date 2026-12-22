use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ThresholdPair {
    pub enabled: bool,
    pub warn: f64,
    pub crit: f64,
    pub for_sec: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AlarmPolicy {
    pub cpu_temp: ThresholdPair,
    pub gpu_temp: ThresholdPair,
    pub gpu_hotspot_temp: ThresholdPair,
    pub cpu_usage_pct: ThresholdPair,
    pub memory_usage_pct: ThresholdPair,
    pub gpu_usage_high_pct: ThresholdPair,
    pub gpu_usage_idle_enabled: bool,
    pub gpu_usage_idle_below_pct: f64,
    pub gpu_usage_idle_for_sec: u64,
    pub gpu_vram_pct: ThresholdPair,
    pub offline_enabled: bool,
    pub offline_after_failures: u32,
    pub offline_after_sec: u64,
    pub sensor_error_enabled: bool,
    pub sensor_error_for_sec: u64,
    pub hardware_drop_enabled: bool,
    pub stale_telemetry_enabled: bool,
    pub stale_after_sec: u64,
    pub high_latency_ms: u64,
    pub hysteresis_c: f64,
    pub hysteresis_pct: f64,
    pub renotify_interval_min: u32,
}

impl Default for AlarmPolicy {
    fn default() -> Self {
        Self {
            cpu_temp: ThresholdPair {
                enabled: true,
                warn: 80.0,
                crit: 90.0,
                for_sec: 120,
            },
            gpu_temp: ThresholdPair {
                enabled: true,
                warn: 80.0,
                crit: 85.0,
                for_sec: 120,
            },
            gpu_hotspot_temp: ThresholdPair {
                enabled: true,
                warn: 95.0,
                crit: 105.0,
                for_sec: 120,
            },
            cpu_usage_pct: ThresholdPair {
                enabled: true,
                warn: 90.0,
                crit: 98.0,
                for_sec: 300,
            },
            memory_usage_pct: ThresholdPair {
                enabled: true,
                warn: 85.0,
                crit: 95.0,
                for_sec: 120,
            },
            gpu_usage_high_pct: ThresholdPair {
                enabled: false,
                warn: 95.0,
                crit: 99.0,
                for_sec: 600,
            },
            gpu_usage_idle_enabled: false,
            gpu_usage_idle_below_pct: 5.0,
            gpu_usage_idle_for_sec: 1800,
            gpu_vram_pct: ThresholdPair {
                enabled: true,
                warn: 90.0,
                crit: 98.0,
                for_sec: 120,
            },
            offline_enabled: true,
            offline_after_failures: 3,
            offline_after_sec: 60,
            sensor_error_enabled: true,
            sensor_error_for_sec: 60,
            hardware_drop_enabled: true,
            stale_telemetry_enabled: true,
            stale_after_sec: 90,
            high_latency_ms: 2500,
            hysteresis_c: 2.0,
            hysteresis_pct: 3.0,
            renotify_interval_min: 60,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HostAlarmOverride {
    pub host: String,
    pub policy: AlarmPolicy,
}

/// Redacted view of Telegram settings. Never contains the raw bot token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TelegramSettingsView {
    pub enabled: bool,
    pub token_configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_hint: Option<String>,
    pub chat_id: String,
    pub send_resolved: bool,
    pub dashboard_url: String,
}

impl Default for TelegramSettingsView {
    fn default() -> Self {
        Self {
            enabled: false,
            token_configured: false,
            token_hint: None,
            chat_id: String::new(),
            send_resolved: true,
            dashboard_url: String::new(),
        }
    }
}

/// Write payload for updating Telegram settings from Web UI or CLI setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TelegramSettingsUpdate {
    pub enabled: bool,
    /// Provide a new BotFather token to set/rotate it; omit or pass empty to preserve existing.
    #[serde(default)]
    pub bot_token: Option<String>,
    /// Explicitly wipe stored bot token.
    #[serde(default)]
    pub clear_bot_token: bool,
    pub chat_id: String,
    pub send_resolved: bool,
    #[serde(default)]
    pub dashboard_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccessSettings {
    pub allow_anonymous_view: bool,
}

impl Default for AccessSettings {
    fn default() -> Self {
        Self {
            allow_anonymous_view: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeConfigEntry {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_interval_sec: Option<u64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NodeConfigUpsert {
    pub name: String,
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub poll_interval_sec: Option<u64>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProbeNodeRequest {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MonitorSettingsView {
    pub access: AccessSettings,
    pub alarms: AlarmPolicy,
    pub telegram: TelegramSettingsView,
    pub nodes: Vec<NodeConfigEntry>,
    pub host_overrides: Vec<HostAlarmOverride>,
}

pub fn redact_secret_hint(secret: &str) -> Option<String> {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        Some("••••".to_string())
    } else {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        Some(format!("••••{tail}"))
    }
}
