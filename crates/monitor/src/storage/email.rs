//! The mailbox that alerts are sent through.

use rusqlite::Connection;
use seebeck_protocol::{EmailEncryption, EmailSettingsUpdate, EmailSettingsView};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

use super::{
    Result, Storage, StorageError, clean_dashboard_url, get_kv, save_telegram, set_kv,
    telegram_runtime,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct EmailRuntimeConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub encryption: EmailEncryption,
    pub username: String,
    /// Stored apart from the rest.
    #[serde(skip)]
    pub password: String,
    pub from: String,
    pub to: Vec<String>,
    pub send_resolved: bool,
    /// Kept with the Telegram settings, because there is only one dashboard.
    #[serde(skip)]
    pub dashboard_url: String,
}

impl Default for EmailRuntimeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 587,
            encryption: EmailEncryption::default(),
            username: String::new(),
            password: String::new(),
            from: String::new(),
            to: Vec::new(),
            send_resolved: true,
            dashboard_url: String::new(),
        }
    }
}

/// The password must not reach a log through `{:?}`.
impl std::fmt::Debug for EmailRuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailRuntimeConfig")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl EmailRuntimeConfig {
    /// The address messages come from.
    pub fn sender(&self) -> &str {
        match self.from.as_str() {
            "" => &self.username,
            from => from,
        }
    }

    /// What has to be filled in before anything can be sent.
    pub fn missing(&self) -> Option<&'static str> {
        if self.host.is_empty() {
            Some("a mail server")
        } else if !self.username.is_empty() && self.password.is_empty() {
            Some("a password")
        } else if !is_address(self.sender()) {
            Some("a sender address")
        } else if self.to.is_empty() {
            Some("an address to send to")
        } else {
            None
        }
    }

    /// True when notifications can be delivered.
    pub fn is_ready(&self) -> bool {
        self.enabled && self.missing().is_none()
    }

    /// An error of the mail server without the addresses and names in it. The state of the
    /// monitor is shown to people who may not see the settings.
    pub fn without_names(&self, error: &str) -> String {
        let is_part = |c: char| c.is_alphanumeric() || "@.-_+=!#$%&'*/?^`{|}~".contains(c);
        let private = |word: &str| {
            let word = word.trim_end_matches('.');
            word.contains('@')
                || word.eq_ignore_ascii_case(&self.host)
                || word.eq_ignore_ascii_case(&self.username)
        };
        let mut out = String::new();
        let mut rest = error;
        while let Some(start) = rest.find(is_part) {
            let word = &rest[start..];
            let word = &word[..word.find(|c| !is_part(c)).unwrap_or(word.len())];
            out.push_str(&rest[..start]);
            out.push_str(if private(word) { "[hidden]" } else { word });
            rest = &rest[start + word.len()..];
        }
        out + rest
    }
}

impl Storage {
    /// Internal-only accessor returning the password for outbound delivery.
    pub fn get_email_runtime(&self) -> Result<EmailRuntimeConfig> {
        email_runtime(&self.conn())
    }

    /// Redacted view safe for GET APIs and Web UI. NEVER exposes the password.
    pub fn get_email_view(&self) -> Result<EmailSettingsView> {
        Ok(view(self.get_email_runtime()?))
    }

    pub fn update_email(&self, upd: &EmailSettingsUpdate) -> Result<EmailSettingsView> {
        let refuse = |why: String| Err(StorageError::Validation(why));
        let host = upd.host.trim().to_string();
        let username = upd.username.trim().to_string();
        let from = upd.from.trim().to_string();
        let mut to: Vec<String> = Vec::new();
        for address in upd.to.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
            if !to.iter().any(|known| known == address) {
                to.push(address.into());
            }
        }
        if !host.is_empty() && !is_host(&host) {
            return refuse(format!(
                "'{host}' is not a host name. Enter only the name of the mail server, and the \
                 port in its own field"
            ));
        }
        if upd.port == 0 {
            return refuse("The port must be between 1 and 65535".into());
        }
        for address in to
            .iter()
            .chain([&from].into_iter().filter(|f| !f.is_empty()))
        {
            if !is_address(address) {
                return refuse(format!("'{address}' is not an email address"));
            }
        }
        if upd.encryption == EmailEncryption::None && !username.is_empty() && !is_local(&host) {
            return refuse(
                "Without encryption, others on the network could read the password. Choose \
                 STARTTLS or TLS, or remove the username"
                    .into(),
            );
        }
        let dashboard_url = upd
            .dashboard_url
            .as_deref()
            .map(clean_dashboard_url)
            .transpose()?;

        self.transaction(|tx| {
            let old = email_runtime(tx)?;
            let same_server = old.host.eq_ignore_ascii_case(&host)
                && (old.port, old.encryption) == (upd.port, upd.encryption);
            let password = match &upd.password {
                _ if upd.clear_password || username.is_empty() => String::new(),
                Some(p) if !p.is_empty() => p.clone(),
                _ if same_server || old.password.is_empty() => old.password,
                // Otherwise anybody who may change these settings could have it sent to a
                // server of their own.
                _ => {
                    return refuse(
                        "Enter the password again. The stored one is only used with the server, \
                         port and encryption it was entered for"
                            .into(),
                    );
                }
            };
            let mut telegram = telegram_runtime(tx)?;
            if let Some(url) = dashboard_url
                && url != telegram.dashboard_url
            {
                telegram.dashboard_url = url;
                save_telegram(tx, telegram.clone())?;
            }
            let cfg = EmailRuntimeConfig {
                enabled: upd.enabled,
                host,
                port: upd.port,
                encryption: upd.encryption,
                username,
                password,
                from,
                to,
                send_resolved: upd.send_resolved,
                dashboard_url: telegram.dashboard_url,
            };
            if cfg.enabled
                && let Some(missing) = cfg.missing()
            {
                return refuse(format!("Email needs {missing} before it can be turned on"));
            }
            set_kv(tx, "email_password", &cfg.password)?;
            set_kv(tx, "email_settings", &serde_json::to_string(&cfg)?)?;
            Ok(view(cfg))
        })
    }
}

fn is_address(s: &str) -> bool {
    s.parse::<lettre::Address>().is_ok()
}

fn is_host(s: &str) -> bool {
    s.parse::<IpAddr>().is_ok()
        || s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Whether a connection to this host stays on this machine.
fn is_local(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn email_runtime(conn: &Connection) -> Result<EmailRuntimeConfig> {
    let stored: EmailRuntimeConfig = match get_kv(conn, "email_settings")? {
        Some(s) => serde_json::from_str(&s)?,
        None => EmailRuntimeConfig::default(),
    };
    Ok(EmailRuntimeConfig {
        password: get_kv(conn, "email_password")?.unwrap_or_default(),
        dashboard_url: telegram_runtime(conn)?.dashboard_url,
        ..stored
    })
}

fn view(cfg: EmailRuntimeConfig) -> EmailSettingsView {
    EmailSettingsView {
        enabled: cfg.enabled,
        host: cfg.host,
        port: cfg.port,
        encryption: cfg.encryption,
        username: cfg.username,
        password_configured: !cfg.password.is_empty(),
        from: cfg.from,
        to: cfg.to,
        send_resolved: cfg.send_resolved,
        dashboard_url: cfg.dashboard_url,
    }
}
