use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const DEFAULT_MONITOR_CONFIG_PATH: &str = "/etc/seebeck/monitor.toml";
pub const DEFAULT_MONITOR_BIND: &str = "0.0.0.0:8080";
pub const DEFAULT_DB_PATH: &str = "/var/lib/seebeck/monitor.db";

#[derive(Debug, Error)]
pub enum MonitorConfigError {
    #[error("failed reading config {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed parsing config {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error(
        "{path} cannot be changed here, because the system manages it. On NixOS, set \
         `services.seebeck-monitor.settings` in the system configuration instead."
    )]
    Managed { path: PathBuf },
    #[error("failed writing config {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid monitor configuration: {0}")]
    Invalid(String),
}

impl MonitorConfigError {
    pub(crate) fn write(path: &Path, source: std::io::Error) -> Self {
        let path = path.to_path_buf();
        match source.kind() {
            std::io::ErrorKind::ReadOnlyFilesystem => Self::Managed { path },
            _ => Self::Write { path, source },
        }
    }
}

/// Bootstrap daemon configuration for `seebeck`.
/// Dynamic operational settings (Telegram and mailbox credentials, alarm thresholds, node list,
/// and user accounts/permissions) live in SQLite so the Web UI and CLI edit them atomically.
/// Unknown keys are errors, so a misspelled setting cannot be ignored without notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_db_path")]
    pub db_path: PathBuf,
    #[serde(default = "default_poll_interval_sec")]
    pub poll_interval_sec: u64,
    #[serde(default = "default_poll_timeout_ms")]
    pub poll_timeout_ms: u64,
    #[serde(default = "default_raw_retention_days")]
    pub raw_retention_days: u32,
    /// How long resolved alerts are kept.
    #[serde(default = "default_alert_retention_days")]
    pub alert_retention_days: u32,
    /// Local read-only socket for the CLI and `seebeck mcp`. Normally chosen automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<PathBuf>,
    #[serde(default)]
    pub enable_streamable_mcp: bool,
}

fn default_bind() -> String {
    DEFAULT_MONITOR_BIND.to_string()
}

fn default_db_path() -> PathBuf {
    PathBuf::from(DEFAULT_DB_PATH)
}

fn default_poll_interval_sec() -> u64 {
    10
}

fn default_poll_timeout_ms() -> u64 {
    3000
}

fn default_raw_retention_days() -> u32 {
    30
}

fn default_alert_retention_days() -> u32 {
    365
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            db_path: default_db_path(),
            poll_interval_sec: default_poll_interval_sec(),
            poll_timeout_ms: default_poll_timeout_ms(),
            raw_retention_days: default_raw_retention_days(),
            alert_retention_days: default_alert_retention_days(),
            socket_path: None,
            enable_streamable_mcp: false,
        }
    }
}

impl MonitorConfig {
    pub fn load_or_default(path: &Path) -> Result<Self, MonitorConfigError> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            // Only a file that is really absent, not one that is out of reach.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(MonitorConfigError::Read {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let cfg: Self = toml::from_str(&raw).map_err(|source| MonitorConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), MonitorConfigError> {
        let has_port = |(host, port): (&str, &str)| !host.is_empty() && port.parse::<u16>().is_ok();
        if !self.bind.rsplit_once(':').is_some_and(has_port) {
            return Err(MonitorConfigError::Invalid(format!(
                "bind must be host:port, for example 0.0.0.0:8080 (got '{}')",
                self.bind
            )));
        }
        for days in [self.raw_retention_days, self.alert_retention_days] {
            if !(1..=3650).contains(&days) {
                return Err(MonitorConfigError::Invalid(
                    "retention must be between 1 and 3650 days".into(),
                ));
            }
        }
        if self.poll_interval_sec == 0 || self.poll_interval_sec > 3600 {
            return Err(MonitorConfigError::Invalid(
                "poll_interval_sec must be between 1 and 3600".into(),
            ));
        }
        if self.poll_timeout_ms < 200 || self.poll_timeout_ms > 60_000 {
            return Err(MonitorConfigError::Invalid(
                "poll_timeout_ms must be between 200 and 60000".into(),
            ));
        }
        Ok(())
    }

    /// Writes the file, unless it already says the same: that keeps the comments in it, and
    /// lets setup run where the system manages the file.
    pub fn save(&self, path: &Path) -> Result<(), MonitorConfigError> {
        self.validate()?;
        if path.exists() && Self::load_or_default(path).is_ok_and(|saved| saved == *self) {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| MonitorConfigError::write(path, e))?;
        }
        let body = format!(
            "# Seebeck Central Monitor Bootstrap Configuration\n\
             # Nodes, alarm thresholds, Telegram and mailbox credentials, and user accounts/permissions\n\
             # are stored in SQLite and editable from the Web UI or `seebeck setup`.\n\n\
             {}",
            toml::to_string_pretty(self).expect("MonitorConfig serialization cannot fail")
        );
        std::fs::write(path, body).map_err(|e| MonitorConfigError::write(path, e))
    }
}
