use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/seebeck/node.toml";
pub const DEFAULT_BIND: &str = "0.0.0.0:9110";
pub const DEFAULT_POLL_INTERVAL_SEC: u64 = 5;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to parse config file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("failed to write config file {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

/// Stateless node daemon configuration.
/// Intentionally contains ZERO alarm thresholds, alert state, or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_poll_interval_sec")]
    pub poll_interval_sec: u64,
    #[serde(default)]
    pub hostname_override: Option<String>,
}

fn default_bind() -> String {
    DEFAULT_BIND.to_string()
}

fn default_poll_interval_sec() -> u64 {
    DEFAULT_POLL_INTERVAL_SEC
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            poll_interval_sec: default_poll_interval_sec(),
            hostname_override: None,
        }
    }
}

impl NodeConfig {
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let cfg: Self = toml::from_str(&raw).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.poll_interval_sec == 0 || self.poll_interval_sec > 3600 {
            return Err(ConfigError::Invalid(
                "poll_interval_sec must be between 1 and 3600".into(),
            ));
        }
        if self.bind.trim().is_empty() {
            return Err(ConfigError::Invalid("bind address cannot be empty".into()));
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: path.to_path_buf(),
                source,
            })?;
        }
        let body = format!(
            "# Seebeck Node Configuration (stateless, read-only HTTP GET daemon)\n\
             # All alarm thresholds and credentials live exclusively on the central seebeck monitor.\n\n\
             {}",
            toml::to_string_pretty(self).expect("NodeConfig serialization cannot fail")
        );
        std::fs::write(path, body).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    }
}
