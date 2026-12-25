use ipnet::{IpNet, Ipv4Net};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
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
    #[error(
        "{path} cannot be changed here, because the system manages it. On NixOS, set \
         `services.seebeck-node.settings` in the system configuration instead."
    )]
    Managed { path: PathBuf },
    #[error("failed to write config file {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

impl ConfigError {
    pub(crate) fn write(path: &Path, source: std::io::Error) -> Self {
        let path = path.to_path_buf();
        match source.kind() {
            std::io::ErrorKind::ReadOnlyFilesystem => Self::Managed { path },
            _ => Self::Write { path, source },
        }
    }
}

/// An address or network that may read this node, such as `10.0.1.5` or `10.0.1.0/24`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedSource(IpNet);

impl AllowedSource {
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.0.contains(&ip)
    }
}

/// Callers are compared as plain IPv4, so `::ffff:10.0.1.5` must be read as 10.0.1.5.
fn plain_ipv4(net: IpNet) -> IpNet {
    if let IpNet::V6(v6) = net
        && let Some(v4) = v6.addr().to_ipv4_mapped()
        && let Some(prefix) = v6.prefix_len().checked_sub(96)
        && let Ok(net) = Ipv4Net::new(v4, prefix)
    {
        return net.into();
    }
    net
}

impl FromStr for AllowedSource {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        s.parse::<IpNet>()
            .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
            .map(|net| Self(plain_ipv4(net)))
            .map_err(|_| format!("'{s}' is not an IP address or network (e.g. 10.0.1.0/24)"))
    }
}

/// Stateless node daemon configuration.
/// Intentionally contains ZERO alarm thresholds, alert state, or credentials.
/// Unknown keys are errors, so a misspelled `allow_from` cannot leave the node open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_poll_interval_sec")]
    pub poll_interval_sec: u64,
    #[serde(default)]
    pub hostname_override: Option<String>,
    /// Addresses and networks that may read this node, besides the machine itself.
    /// Empty means everyone who can reach the port.
    #[serde(default)]
    pub allow_from: Vec<String>,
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
            allow_from: Vec::new(),
        }
    }
}

impl NodeConfig {
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            // Only a file that is really absent: one that is out of reach may hold a
            // list of allowed addresses.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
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
        if self.bind.parse::<SocketAddr>().is_err() && !is_host_port(&self.bind) {
            return Err(ConfigError::Invalid(format!(
                "bind must be host:port, for example 0.0.0.0:9110 (got '{}')",
                self.bind
            )));
        }
        self.allowed_sources()?;
        Ok(())
    }

    pub fn allowed_sources(&self) -> Result<Vec<AllowedSource>, ConfigError> {
        self.allow_from
            .iter()
            .map(|s| {
                s.parse()
                    .map_err(|e| ConfigError::Invalid(format!("allow_from: {e}")))
            })
            .collect()
    }

    /// Writes the file, unless it already says the same: that keeps the comments in it, and
    /// lets setup run where the system manages the file.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        if path.exists() && Self::load_or_default(path).is_ok_and(|saved| saved == *self) {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ConfigError::write(path, e))?;
        }
        let body = format!(
            "# Seebeck Node Configuration (stateless, read-only HTTP GET daemon)\n\
             # All alarm thresholds and credentials live exclusively on the central seebeck monitor.\n\n\
             {}",
            toml::to_string_pretty(self).expect("NodeConfig serialization cannot fail")
        );
        std::fs::write(path, body).map_err(|e| ConfigError::write(path, e))
    }
}

fn is_host_port(bind: &str) -> bool {
    bind.rsplit_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok())
}
