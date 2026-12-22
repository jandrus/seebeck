use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AlarmPolicy, HostAlarmOverride, NodeSnapshot};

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
pub struct ProbeNodeResponse {
    pub latency_ms: u64,
    pub snapshot: NodeSnapshot,
}

/// Settings the caller may see. A section is absent without its `manage_*` permission.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct MonitorSettingsView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alarms: Option<AlarmPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telegram: Option<TelegramSettingsView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<NodeConfigEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_overrides: Option<Vec<HostAlarmOverride>>,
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
