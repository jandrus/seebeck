//! SQLite storage. The monitor process is the only one that keeps this file open;
//! other local programs use the socket (see `client.rs`).

pub mod alerts;
pub mod disks;
pub mod email;
pub mod history;
pub mod nodes;
mod schema;
pub mod users;

use jiff::fmt::temporal::DateTimePrinter;
use jiff::tz::Offset;
use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use seebeck_protocol::{
    AccessSettings, AlarmPolicy, StoredPolicy, TelegramSettingsUpdate, TelegramSettingsView,
    redact_secret_hint,
};
use std::fs::{OpenOptions, Permissions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = StorageError> = std::result::Result<T, E>;

#[derive(Clone)]
pub struct TelegramRuntimeConfig {
    pub enabled: bool,
    pub bot_token: String,
    pub chat_id: String,
    pub send_resolved: bool,
    pub dashboard_url: String,
}

/// The bot token must not reach a log through `{:?}`.
impl std::fmt::Debug for TelegramRuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramRuntimeConfig")
            .field("enabled", &self.enabled)
            .field("chat_id", &self.chat_id)
            .finish_non_exhaustive()
    }
}

impl TelegramRuntimeConfig {
    /// True when notifications can be delivered.
    pub fn is_ready(&self) -> bool {
        self.enabled && !self.bot_token.is_empty() && !self.chat_id.is_empty()
    }
}

pub struct Storage {
    path: PathBuf,
    /// For history, which can take long and must not hold up polling. `None` for a
    /// database in memory. Declared first so that it closes first: the last connection
    /// to close tidies up the -wal file, which a read-only one cannot.
    reader: Option<Mutex<Connection>>,
    conn: Mutex<Connection>,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        // The file holds the bot token, the mailbox password and password hashes.
        if !path.exists() {
            create_private(path)?;
        }
        // Before SQLite opens it, because its -wal and -shm files copy this mode.
        make_private(path)?;
        for suffix in ["-wal", "-shm"] {
            let extra = with_suffix(path, suffix);
            if extra.exists() {
                make_private(&extra)?;
            }
        }
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;
        // SQLite opens a file it may not write without complaint, and every later
        // write would fail while the service looked healthy.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS write_check (at TEXT PRIMARY KEY)",
            [],
        )?;
        conn.execute("DROP TABLE write_check", [])?;
        schema::migrate(&mut conn, Some(path))?;
        let reader = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        reader.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self {
            path: path.to_path_buf(),
            reader: Some(Mutex::new(reader)),
            conn: Mutex::new(conn),
        })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        schema::migrate(&mut conn, None)?;
        Ok(Self {
            path: PathBuf::from(":memory:"),
            reader: None,
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A connection for reading history.
    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.reader
            .as_ref()
            .unwrap_or(&self.conn)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` in one transaction. An error undoes everything `f` wrote.
    pub fn transaction<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    #[cfg(test)]
    pub fn execute(&self, sql: &str) {
        self.conn().execute_batch(sql).unwrap();
    }

    pub fn db_size_bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    // ---------- Settings (Access, Alarms, Telegram) ----------

    pub fn get_access_settings(&self) -> Result<AccessSettings> {
        match get_kv(&self.conn(), "access")? {
            Some(s) => Ok(serde_json::from_str(&s)?),
            None => Ok(AccessSettings::default()),
        }
    }

    pub fn set_access_settings(&self, access: &AccessSettings) -> Result<()> {
        set_kv(&self.conn(), "access", &serde_json::to_string(access)?)
    }

    /// The fleet-wide policy. `last_valid` supplies any field that cannot be read.
    pub fn get_alarm_policy(&self, last_valid: &AlarmPolicy) -> Result<StoredPolicy> {
        load_policy(&self.conn(), last_valid)
    }

    pub fn set_alarm_policy(&self, policy: &AlarmPolicy) -> Result<()> {
        policy.validate().map_err(StorageError::Validation)?;
        self.transaction(|tx| {
            // A fleet-wide change must not make a host's combined policy invalid.
            for ov in nodes::list_overrides(tx)? {
                policy
                    .with_override(&ov.overrides)
                    .validate()
                    .map_err(|e| {
                        StorageError::Validation(format!(
                            "this conflicts with the override for host '{}': {e}",
                            ov.host
                        ))
                    })?;
            }
            set_kv(tx, "alarms", &serde_json::to_string(policy)?)
        })
    }

    /// Internal-only accessor returning raw Telegram bot token for outbound delivery.
    pub fn get_telegram_runtime(&self) -> Result<TelegramRuntimeConfig> {
        telegram_runtime(&self.conn())
    }

    /// Redacted view safe for GET APIs and Web UI. NEVER exposes raw bot_token.
    pub fn get_telegram_view(&self) -> Result<TelegramSettingsView> {
        Ok(telegram_view(self.get_telegram_runtime()?))
    }

    pub fn update_telegram(&self, upd: &TelegramSettingsUpdate) -> Result<TelegramSettingsView> {
        let dashboard_url = clean_dashboard_url(&upd.dashboard_url)?;
        self.transaction(|tx| {
            let bot_token = match &upd.bot_token {
                _ if upd.clear_bot_token => String::new(),
                Some(t) if !t.trim().is_empty() => t.trim().to_string(),
                _ => telegram_runtime(tx)?.bot_token,
            };
            let cfg = TelegramRuntimeConfig {
                enabled: upd.enabled,
                bot_token,
                chat_id: upd.chat_id.trim().to_string(),
                send_resolved: upd.send_resolved,
                dashboard_url,
            };
            if cfg.enabled && !cfg.is_ready() {
                return Err(StorageError::Validation(
                    "Telegram needs both a bot token and a chat ID before it can be enabled".into(),
                ));
            }
            save_telegram(tx, cfg)
        })
    }

    // ---------- Retention ----------

    /// Deletes data past its retention, and expired sessions.
    pub fn prune(&self, now: Timestamp, keep: Retention) -> Result<usize> {
        let before = |n: u32| now - days(n.max(1).into());
        let samples = before(keep.sample_days).as_second();
        let alerts = db_time(before(keep.alert_days));
        let week = db_time(before(7));
        self.transaction(|tx| {
            let mut n = tx.execute("DELETE FROM host_samples WHERE ts < ?1", params![samples])?;
            n += tx.execute("DELETE FROM gpu_samples WHERE ts < ?1", params![samples])?;
            n += disks::prune(tx, samples)?;
            n += tx.execute(
                "DELETE FROM alerts WHERE state = 'resolved' AND resolved_at < ?1",
                params![alerts],
            )?;
            n += tx.execute("DELETE FROM silences WHERE ends_at < ?1", params![week])?;
            n += tx.execute(
                "DELETE FROM notifications WHERE COALESCE(sent_at, dropped_at) < ?1",
                params![week],
            )?;
            n += tx.execute(
                "DELETE FROM sessions WHERE expires_at < ?1",
                params![db_time(now)],
            )?;
            Ok(n)
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Retention {
    pub sample_days: u32,
    pub alert_days: u32,
}

/// `monitor.db` and `-wal` give `monitor.db-wal`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// An empty file that only its owner can read. An existing one is replaced.
fn create_private(path: &Path) -> Result<()> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    make_private(path)
}

/// Takes away what the group and others may do.
fn make_private(path: &Path) -> Result<()> {
    let mode = std::fs::metadata(path)?.permissions().mode();
    if mode & 0o077 != 0 {
        std::fs::set_permissions(path, Permissions::from_mode(mode & 0o700))?;
    }
    Ok(())
}

fn get_kv(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM kv_settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?)
}

fn set_kv(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO kv_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn load_policy(conn: &Connection, last_valid: &AlarmPolicy) -> Result<StoredPolicy> {
    Ok(match get_kv(conn, "alarms")? {
        Some(raw) => AlarmPolicy::from_stored(&raw, last_valid),
        None => StoredPolicy {
            policy: AlarmPolicy::default(),
            unreadable: Vec::new(),
        },
    })
}

fn telegram_runtime(conn: &Connection) -> Result<TelegramRuntimeConfig> {
    let meta: TelegramSettingsView = match get_kv(conn, "telegram_meta")? {
        Some(s) => serde_json::from_str(&s)?,
        None => TelegramSettingsView::default(),
    };
    Ok(TelegramRuntimeConfig {
        enabled: meta.enabled,
        bot_token: get_kv(conn, "telegram_bot_token")?.unwrap_or_default(),
        chat_id: meta.chat_id,
        send_resolved: meta.send_resolved,
        dashboard_url: meta.dashboard_url,
    })
}

fn save_telegram(conn: &Connection, cfg: TelegramRuntimeConfig) -> Result<TelegramSettingsView> {
    set_kv(conn, "telegram_bot_token", &cfg.bot_token)?;
    let view = telegram_view(cfg);
    set_kv(conn, "telegram_meta", &serde_json::to_string(&view)?)?;
    Ok(view)
}

fn clean_dashboard_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let is_web = url.starts_with("http://") || url.starts_with("https://");
    if !url.is_empty() && !is_web {
        return Err(StorageError::Validation(
            "dashboard_url must start with http:// or https://".into(),
        ));
    }
    Ok(url.into())
}

fn telegram_view(cfg: TelegramRuntimeConfig) -> TelegramSettingsView {
    let token_hint = redact_secret_hint(&cfg.bot_token);
    TelegramSettingsView {
        enabled: cfg.enabled,
        token_configured: token_hint.is_some(),
        token_hint,
        chat_id: cfg.chat_id,
        send_resolved: cfg.send_resolved,
        dashboard_url: cfg.dashboard_url,
    }
}

/// Days of exactly 24 hours.
fn days(n: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * n)
}

/// A time as the database holds it. SQL compares and sorts these texts, so every one has
/// the same form: UTC as `+00:00`, and 0, 3, 6 or 9 digits after the second.
pub(crate) fn db_time(t: Timestamp) -> String {
    let digits = match t.subsec_nanosecond() {
        0 => 0,
        n if n % 1_000_000 == 0 => 3,
        n if n % 1_000 == 0 => 6,
        _ => 9,
    };
    DateTimePrinter::new()
        .precision(Some(digits))
        .timestamp_with_offset_to_string(&t, Offset::UTC)
}

/// A time that cannot be read counts as very old, so it can never look fresh.
pub(crate) fn parse_dt(s: &str) -> Timestamp {
    s.parse().unwrap_or(Timestamp::UNIX_EPOCH)
}

fn opt_dt(value: Option<String>) -> Option<Timestamp> {
    value.map(|s| parse_dt(&s))
}

fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(err, _)
        if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE)
}

/// Stores an enum by its wire name.
fn name_of<T: serde::Serialize>(value: T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        _ => unreachable!("only unit enums are stored by name"),
    }
}
