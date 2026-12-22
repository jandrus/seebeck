use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use seebeck_protocol::{
    AccessSettings, AlarmPolicy, AlertConditionKind, AlertEvent, AlertSeverity, AlertState,
    CreateSilenceRequest, CreateUserRequest, HistoryPoint, HostAlarmOverride, NodeConfigEntry,
    NodeConfigUpsert, NodeSnapshot, SilenceRecord, TelegramSettingsUpdate, TelegramSettingsView,
    UpdateUserRequest, UserPermissions, UserRole, UserView, redact_secret_hint,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;

use crate::auth::{
    SESSION_TTL_DAYS, generate_session_token, hash_password, hash_session_token, verify_password,
};

const CURRENT_SCHEMA_VERSION: u32 = 1;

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
    #[error("validation error: {0}")]
    Validation(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct StoredNodeRuntime {
    pub config: NodeConfigEntry,
    pub baseline_gpu_count: Option<u32>,
    pub baseline_gpu_uuids: Vec<String>,
    pub baseline_has_cpu_temp: bool,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_latency_ms: Option<u64>,
    pub consecutive_failures: u32,
    pub first_failure_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub latest_snapshot: Option<NodeSnapshot>,
}

#[derive(Debug, Clone)]
pub struct FiringAlertRecord {
    pub alert: AlertEvent,
    pub last_notified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct TelegramRuntimeConfig {
    pub enabled: bool,
    pub bot_token: String,
    pub chat_id: String,
    pub send_resolved: bool,
    pub dashboard_url: String,
}

pub struct Storage {
    path: PathBuf,
    conn: Mutex<Connection>,
}

impl Storage {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        let storage = Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
        };
        storage.migrate()?;
        Ok(storage)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let storage = Self {
            path: PathBuf::from(":memory:"),
            conn: Mutex::new(conn),
        };
        storage.migrate()?;
        Ok(storage)
    }

    pub fn db_size_bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    fn migrate(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS kv_settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS users (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    username TEXT NOT NULL UNIQUE,
                    password_hash TEXT NOT NULL,
                    role TEXT NOT NULL CHECK (role IN ('admin', 'viewer')),
                    can_view_dashboard INTEGER NOT NULL DEFAULT 1,
                    can_manage_silences INTEGER NOT NULL DEFAULT 0,
                    can_manage_alarms INTEGER NOT NULL DEFAULT 0,
                    can_manage_telegram INTEGER NOT NULL DEFAULT 0,
                    can_manage_nodes INTEGER NOT NULL DEFAULT 0,
                    can_manage_users INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS sessions (
                    token_hash TEXT PRIMARY KEY,
                    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                    created_at TEXT NOT NULL,
                    expires_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);

                CREATE TABLE IF NOT EXISTS nodes (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE,
                    url TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    tags_json TEXT NOT NULL DEFAULT '[]',
                    poll_interval_sec INTEGER,
                    baseline_gpu_count INTEGER,
                    baseline_gpu_uuids_json TEXT NOT NULL DEFAULT '[]',
                    baseline_has_cpu_temp INTEGER NOT NULL DEFAULT 0,
                    last_seen_at TEXT,
                    last_latency_ms INTEGER,
                    consecutive_failures INTEGER NOT NULL DEFAULT 0,
                    first_failure_at TEXT,
                    last_error TEXT,
                    latest_snapshot_json TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS host_overrides (
                    host TEXT PRIMARY KEY,
                    policy_json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS host_samples (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    host TEXT NOT NULL,
                    ts INTEGER NOT NULL,
                    cpu_pct REAL,
                    cpu_temp_c REAL,
                    mem_pct REAL,
                    mem_used_bytes INTEGER,
                    mem_total_bytes INTEGER,
                    sensor_error_count INTEGER NOT NULL DEFAULT 0,
                    latency_ms INTEGER
                );
                CREATE INDEX IF NOT EXISTS idx_host_samples_host_ts ON host_samples(host, ts);

                CREATE TABLE IF NOT EXISTS gpu_samples (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    host TEXT NOT NULL,
                    gpu_index INTEGER NOT NULL,
                    vendor TEXT NOT NULL,
                    model TEXT NOT NULL,
                    ts INTEGER NOT NULL,
                    temp_c REAL,
                    hotspot_temp_c REAL,
                    util_pct REAL,
                    vram_pct REAL,
                    vram_used_bytes INTEGER,
                    vram_total_bytes INTEGER,
                    power_watts REAL
                );
                CREATE INDEX IF NOT EXISTS idx_gpu_samples_host_ts ON gpu_samples(host, gpu_index, ts);

                CREATE TABLE IF NOT EXISTS alerts (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    fingerprint TEXT NOT NULL UNIQUE,
                    host TEXT NOT NULL,
                    device TEXT,
                    kind TEXT NOT NULL,
                    severity TEXT NOT NULL,
                    state TEXT NOT NULL,
                    metric TEXT NOT NULL,
                    value REAL,
                    threshold REAL,
                    message TEXT NOT NULL,
                    started_at TEXT NOT NULL,
                    last_seen_at TEXT NOT NULL,
                    resolved_at TEXT,
                    last_notified_at TEXT,
                    silenced INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS idx_alerts_state ON alerts(state);

                CREATE TABLE IF NOT EXISTS silences (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    host TEXT,
                    kind TEXT,
                    reason TEXT NOT NULL,
                    created_by TEXT NOT NULL,
                    starts_at TEXT NOT NULL,
                    ends_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_silences_ends ON silences(ends_at);

                PRAGMA user_version = 1;
                ",
            )?;
        }
        debug_assert_eq!(CURRENT_SCHEMA_VERSION, 1);
        Ok(())
    }

    // ---------- Settings (Access, Alarms, Telegram) ----------

    pub fn get_access_settings(&self) -> Result<AccessSettings, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM kv_settings WHERE key = 'access'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(serde_json::from_str(&s)?),
            None => Ok(AccessSettings::default()),
        }
    }

    pub fn set_access_settings(&self, access: &AccessSettings) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO kv_settings (key, value) VALUES ('access', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![serde_json::to_string(access)?],
        )?;
        Ok(())
    }

    pub fn get_alarm_policy(&self) -> Result<AlarmPolicy, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM kv_settings WHERE key = 'alarms'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(serde_json::from_str(&s)?),
            None => Ok(AlarmPolicy::default()),
        }
    }

    pub fn set_alarm_policy(&self, policy: &AlarmPolicy) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO kv_settings (key, value) VALUES ('alarms', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![serde_json::to_string(policy)?],
        )?;
        Ok(())
    }

    pub fn list_host_overrides(&self) -> Result<Vec<HostAlarmOverride>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt =
            conn.prepare("SELECT host, policy_json FROM host_overrides ORDER BY host")?;
        let rows = stmt.query_map([], |r| {
            let host: String = r.get(0)?;
            let json: String = r.get(1)?;
            Ok((host, json))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (host, json) = row?;
            out.push(HostAlarmOverride {
                host,
                policy: serde_json::from_str(&json)?,
            });
        }
        Ok(out)
    }

    pub fn get_effective_alarm_policy(&self, host: &str) -> Result<AlarmPolicy, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let override_json: Option<String> = conn
            .query_row(
                "SELECT policy_json FROM host_overrides WHERE host = ?1",
                params![host],
                |r| r.get(0),
            )
            .optional()?;
        drop(conn);
        match override_json {
            Some(j) => Ok(serde_json::from_str(&j)?),
            None => self.get_alarm_policy(),
        }
    }

    pub fn set_host_alarm_override(
        &self,
        host: &str,
        policy: &AlarmPolicy,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO host_overrides (host, policy_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(host) DO UPDATE SET policy_json = excluded.policy_json, updated_at = excluded.updated_at",
            params![host, serde_json::to_string(policy)?, now.to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn delete_host_alarm_override(&self, host: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute("DELETE FROM host_overrides WHERE host = ?1", params![host])?;
        Ok(())
    }

    /// Internal-only accessor returning raw Telegram bot token for outbound delivery.
    pub fn get_telegram_runtime(&self) -> Result<TelegramRuntimeConfig, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let meta_raw: Option<String> = conn
            .query_row(
                "SELECT value FROM kv_settings WHERE key = 'telegram_meta'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let token: String = conn
            .query_row(
                "SELECT value FROM kv_settings WHERE key = 'telegram_bot_token'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();

        let meta: TelegramSettingsView = match meta_raw {
            Some(s) => serde_json::from_str(&s)?,
            None => TelegramSettingsView::default(),
        };
        Ok(TelegramRuntimeConfig {
            enabled: meta.enabled,
            bot_token: token,
            chat_id: meta.chat_id,
            send_resolved: meta.send_resolved,
            dashboard_url: meta.dashboard_url,
        })
    }

    /// Redacted view safe for GET APIs and Web UI. NEVER exposes raw bot_token.
    pub fn get_telegram_view(&self) -> Result<TelegramSettingsView, StorageError> {
        let rt = self.get_telegram_runtime()?;
        let hint = redact_secret_hint(&rt.bot_token);
        Ok(TelegramSettingsView {
            enabled: rt.enabled,
            token_configured: hint.is_some(),
            token_hint: hint,
            chat_id: rt.chat_id,
            send_resolved: rt.send_resolved,
            dashboard_url: rt.dashboard_url,
        })
    }

    pub fn update_telegram(
        &self,
        upd: &TelegramSettingsUpdate,
    ) -> Result<TelegramSettingsView, StorageError> {
        let existing = self.get_telegram_runtime()?;
        let new_token = if upd.clear_bot_token {
            String::new()
        } else if let Some(t) = &upd.bot_token {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                existing.bot_token
            } else {
                trimmed.to_string()
            }
        } else {
            existing.bot_token
        };

        let hint = redact_secret_hint(&new_token);
        let view = TelegramSettingsView {
            enabled: upd.enabled,
            token_configured: hint.is_some(),
            token_hint: hint,
            chat_id: upd.chat_id.trim().to_string(),
            send_resolved: upd.send_resolved,
            dashboard_url: upd.dashboard_url.trim().to_string(),
        };

        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO kv_settings (key, value) VALUES ('telegram_meta', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![serde_json::to_string(&view)?],
        )?;
        conn.execute(
            "INSERT INTO kv_settings (key, value) VALUES ('telegram_bot_token', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![new_token],
        )?;
        Ok(view)
    }

    // ---------- Users & RBAC Sessions ----------

    pub fn user_count(&self) -> Result<i64, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
        Ok(count)
    }

    pub fn create_user(
        &self,
        req: &CreateUserRequest,
        now: DateTime<Utc>,
    ) -> Result<UserView, StorageError> {
        let username = req.username.trim().to_string();
        if username.is_empty() || username.len() > 64 {
            return Err(StorageError::Validation(
                "username must be 1..=64 characters".into(),
            ));
        }
        let hash = hash_password(&req.password).map_err(StorageError::Validation)?;
        let perms = match (req.role, req.permissions) {
            (UserRole::Admin, _) => UserPermissions::admin_all(),
            (UserRole::Viewer, Some(p)) => p,
            (UserRole::Viewer, None) => UserPermissions::viewer_default(),
        };
        let now_str = now.to_rfc3339();

        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let res = conn.execute(
            "INSERT INTO users (
                username, password_hash, role,
                can_view_dashboard, can_manage_silences, can_manage_alarms,
                can_manage_telegram, can_manage_nodes, can_manage_users,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                username,
                hash,
                req.role.as_str(),
                perms.view_dashboard as i64,
                perms.manage_silences as i64,
                perms.manage_alarms as i64,
                perms.manage_telegram as i64,
                perms.manage_nodes as i64,
                perms.manage_users as i64,
                now_str,
                now_str,
            ],
        );
        if let Err(rusqlite::Error::SqliteFailure(err, _)) = res {
            if err.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE {
                return Err(StorageError::Conflict(format!(
                    "user '{username}' already exists"
                )));
            }
            return Err(StorageError::Sqlite(rusqlite::Error::SqliteFailure(
                err, None,
            )));
        }
        res?;
        let id = conn.last_insert_rowid();
        Ok(UserView {
            id,
            username,
            role: req.role,
            permissions: perms,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn list_users(&self) -> Result<Vec<UserView>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, username, role,
                    can_view_dashboard, can_manage_silences, can_manage_alarms,
                    can_manage_telegram, can_manage_nodes, can_manage_users,
                    created_at, updated_at
             FROM users ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], map_user_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_user(
        &self,
        id: i64,
        req: &UpdateUserRequest,
        now: DateTime<Utc>,
    ) -> Result<UserView, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let existing: UserView = conn
            .query_row(
                "SELECT id, username, role,
                        can_view_dashboard, can_manage_silences, can_manage_alarms,
                        can_manage_telegram, can_manage_nodes, can_manage_users,
                        created_at, updated_at
                 FROM users WHERE id = ?1",
                params![id],
                map_user_row,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("user id {id}")))?;

        let new_role = req.role.unwrap_or(existing.role);
        // Protect last admin invariant
        if existing.role == UserRole::Admin && new_role != UserRole::Admin {
            let admin_count: i64 =
                conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| {
                    r.get(0)
                })?;
            if admin_count <= 1 {
                return Err(StorageError::Conflict(
                    "cannot demote the last remaining admin user".into(),
                ));
            }
        }

        let new_perms = match new_role {
            UserRole::Admin => UserPermissions::admin_all(),
            UserRole::Viewer => req.permissions.unwrap_or(existing.permissions),
        };

        let now_str = now.to_rfc3339();
        if let Some(pw) = &req.password
            && !pw.is_empty()
        {
            let new_hash = hash_password(pw).map_err(StorageError::Validation)?;
            conn.execute(
                "UPDATE users SET password_hash = ?1 WHERE id = ?2",
                params![new_hash, id],
            )?;
        }

        conn.execute(
            "UPDATE users SET
                role = ?1,
                can_view_dashboard = ?2,
                can_manage_silences = ?3,
                can_manage_alarms = ?4,
                can_manage_telegram = ?5,
                can_manage_nodes = ?6,
                can_manage_users = ?7,
                updated_at = ?8
             WHERE id = ?9",
            params![
                new_role.as_str(),
                new_perms.view_dashboard as i64,
                new_perms.manage_silences as i64,
                new_perms.manage_alarms as i64,
                new_perms.manage_telegram as i64,
                new_perms.manage_nodes as i64,
                new_perms.manage_users as i64,
                now_str,
                id,
            ],
        )?;

        Ok(UserView {
            id,
            username: existing.username,
            role: new_role,
            permissions: new_perms,
            created_at: existing.created_at,
            updated_at: now,
        })
    }

    pub fn delete_user(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let role_str: Option<String> = conn
            .query_row("SELECT role FROM users WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(role_str) = role_str else {
            return Err(StorageError::NotFound(format!("user id {id}")));
        };
        if role_str == "admin" {
            let admin_count: i64 =
                conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| {
                    r.get(0)
                })?;
            if admin_count <= 1 {
                return Err(StorageError::Conflict(
                    "cannot delete the last remaining admin user".into(),
                ));
            }
        }
        conn.execute("DELETE FROM users WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn authenticate_and_create_session(
        &self,
        username: &str,
        password: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<(UserView, String)>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let row: Option<(UserView, String)> = conn
            .query_row(
                "SELECT id, username, role,
                        can_view_dashboard, can_manage_silences, can_manage_alarms,
                        can_manage_telegram, can_manage_nodes, can_manage_users,
                        created_at, updated_at, password_hash
                 FROM users WHERE username = ?1",
                params![username.trim()],
                |r| {
                    let user = map_user_row(r)?;
                    let hash: String = r.get(11)?;
                    Ok((user, hash))
                },
            )
            .optional()?;

        let Some((user, hash)) = row else {
            return Ok(None);
        };
        if !verify_password(password, &hash) {
            return Ok(None);
        }

        let (raw_token, token_hash) = generate_session_token();
        let expires = now + Duration::days(SESSION_TTL_DAYS);
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![token_hash, user.id, now.to_rfc3339(), expires.to_rfc3339()],
        )?;
        Ok(Some((user, raw_token)))
    }

    pub fn create_session_for_user(
        &self,
        user_id: i64,
        now: DateTime<Utc>,
    ) -> Result<String, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let (raw_token, token_hash) = generate_session_token();
        let expires = now + Duration::days(SESSION_TTL_DAYS);
        conn.execute(
            "INSERT INTO sessions (token_hash, user_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![token_hash, user_id, now.to_rfc3339(), expires.to_rfc3339()],
        )?;
        Ok(raw_token)
    }

    pub fn get_session_user(
        &self,
        raw_token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<UserView>, StorageError> {
        let token_hash = hash_session_token(raw_token);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let row: Option<(UserView, String)> = conn
            .query_row(
                "SELECT u.id, u.username, u.role,
                        u.can_view_dashboard, u.can_manage_silences, u.can_manage_alarms,
                        u.can_manage_telegram, u.can_manage_nodes, u.can_manage_users,
                        u.created_at, u.updated_at, s.expires_at
                 FROM sessions s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1",
                params![token_hash],
                |r| {
                    let user = map_user_row(r)?;
                    let expires: String = r.get(11)?;
                    Ok((user, expires))
                },
            )
            .optional()?;

        let Some((user, expires_str)) = row else {
            return Ok(None);
        };
        let expires = parse_dt(&expires_str);
        if expires <= now {
            let _ = conn.execute(
                "DELETE FROM sessions WHERE token_hash = ?1",
                params![token_hash],
            );
            return Ok(None);
        }
        Ok(Some(user))
    }

    pub fn delete_session(&self, raw_token: &str) -> Result<(), StorageError> {
        let token_hash = hash_session_token(raw_token);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            params![token_hash],
        )?;
        Ok(())
    }

    // ---------- Nodes & Samples ----------

    pub fn upsert_node(
        &self,
        id: Option<i64>,
        req: &NodeConfigUpsert,
        now: DateTime<Utc>,
    ) -> Result<NodeConfigEntry, StorageError> {
        let name = req.name.trim().to_string();
        let url = req.url.trim().trim_end_matches('/').to_string();
        if name.is_empty() {
            return Err(StorageError::Validation("node name cannot be empty".into()));
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(StorageError::Validation(
                "node url must start with http:// or https://".into(),
            ));
        }
        let tags_json = serde_json::to_string(&req.tags)?;
        let now_str = now.to_rfc3339();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        let row_id = if let Some(node_id) = id {
            let changed = conn.execute(
                "UPDATE nodes SET name = ?1, url = ?2, enabled = ?3, tags_json = ?4,
                                  poll_interval_sec = ?5, updated_at = ?6
                 WHERE id = ?7",
                params![
                    name,
                    url,
                    req.enabled as i64,
                    tags_json,
                    req.poll_interval_sec.map(|v| v as i64),
                    now_str,
                    node_id
                ],
            )?;
            if changed == 0 {
                return Err(StorageError::NotFound(format!("node id {node_id}")));
            }
            node_id
        } else {
            conn.execute(
                "INSERT INTO nodes (name, url, enabled, tags_json, poll_interval_sec, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(name) DO UPDATE SET
                   url = excluded.url,
                   enabled = excluded.enabled,
                   tags_json = excluded.tags_json,
                   poll_interval_sec = excluded.poll_interval_sec,
                   updated_at = excluded.updated_at",
                params![
                    name,
                    url,
                    req.enabled as i64,
                    tags_json,
                    req.poll_interval_sec.map(|v| v as i64),
                    now_str,
                    now_str,
                ],
            )?;
            conn.query_row("SELECT id FROM nodes WHERE name = ?1", params![name], |r| {
                r.get(0)
            })?
        };

        let entry = conn.query_row(
            "SELECT id, name, url, enabled, tags_json, poll_interval_sec, created_at, updated_at
             FROM nodes WHERE id = ?1",
            params![row_id],
            map_node_config_row,
        )?;
        Ok(entry)
    }

    pub fn delete_node(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute("DELETE FROM nodes WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!("node id {id}")));
        }
        Ok(())
    }

    pub fn list_nodes_runtime(&self) -> Result<Vec<StoredNodeRuntime>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, name, url, enabled, tags_json, poll_interval_sec, created_at, updated_at,
                    baseline_gpu_count, baseline_gpu_uuids_json, baseline_has_cpu_temp,
                    last_seen_at, last_latency_ms, consecutive_failures, first_failure_at,
                    last_error, latest_snapshot_json
             FROM nodes ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], map_node_runtime_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn record_poll_success(
        &self,
        node_id: i64,
        host: &str,
        snap: &NodeSnapshot,
        latency_ms: u64,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let snap_json = serde_json::to_string(snap)?;
        let ts = now.timestamp();

        // Update hardware baseline monotonically when healthy (tracks max observed GPUs & CPU temp sensor presence)
        let (prev_gpu_count, prev_uuids_json, prev_has_cpu): (Option<i64>, String, i64) = conn
            .query_row(
                "SELECT baseline_gpu_count, baseline_gpu_uuids_json, baseline_has_cpu_temp
                 FROM nodes WHERE id = ?1",
                params![node_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let mut uuids: Vec<String> = serde_json::from_str(&prev_uuids_json).unwrap_or_default();
        for g in &snap.gpus {
            if let Some(u) = &g.uuid
                && !uuids.contains(u)
            {
                uuids.push(u.clone());
            }
        }
        let curr_gpu_count = snap.gpus.len() as i64;
        let new_baseline_gpu_count = prev_gpu_count
            .map(|p| p.max(curr_gpu_count))
            .unwrap_or(curr_gpu_count);
        let new_has_cpu_temp = if prev_has_cpu != 0 || snap.cpu.temp_c.is_some() {
            1
        } else {
            0
        };

        conn.execute(
            "UPDATE nodes SET
                baseline_gpu_count = ?1,
                baseline_gpu_uuids_json = ?2,
                baseline_has_cpu_temp = ?3,
                last_seen_at = ?4,
                last_latency_ms = ?5,
                consecutive_failures = 0,
                first_failure_at = NULL,
                last_error = NULL,
                latest_snapshot_json = ?6
             WHERE id = ?7",
            params![
                new_baseline_gpu_count,
                serde_json::to_string(&uuids)?,
                new_has_cpu_temp,
                now.to_rfc3339(),
                latency_ms as i64,
                snap_json,
                node_id
            ],
        )?;

        conn.execute(
            "INSERT INTO host_samples (
                host, ts, cpu_pct, cpu_temp_c, mem_pct, mem_used_bytes, mem_total_bytes,
                sensor_error_count, latency_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                host,
                ts,
                snap.cpu.usage_pct,
                snap.cpu.temp_c,
                snap.memory.usage_pct,
                snap.memory.used_bytes as i64,
                snap.memory.total_bytes as i64,
                snap.sensor_errors.len() as i64,
                latency_ms as i64,
            ],
        )?;

        for g in &snap.gpus {
            conn.execute(
                "INSERT INTO gpu_samples (
                    host, gpu_index, vendor, model, ts, temp_c, hotspot_temp_c,
                    util_pct, vram_pct, vram_used_bytes, vram_total_bytes, power_watts
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    host,
                    g.index as i64,
                    format!("{:?}", g.vendor).to_ascii_lowercase(),
                    g.model,
                    ts,
                    g.temp_c,
                    g.hotspot_temp_c,
                    g.util_pct,
                    g.vram_pct,
                    g.vram_used_bytes.map(|v| v as i64),
                    g.vram_total_bytes.map(|v| v as i64),
                    g.power_watts,
                ],
            )?;
        }

        Ok(())
    }

    pub fn record_poll_failure(
        &self,
        node_id: i64,
        err_msg: &str,
        now: DateTime<Utc>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE nodes SET
                consecutive_failures = consecutive_failures + 1,
                first_failure_at = COALESCE(first_failure_at, ?1),
                last_error = ?2
             WHERE id = ?3",
            params![now.to_rfc3339(), err_msg, node_id],
        )?;
        Ok(())
    }

    pub fn reset_node_baseline(&self, node_id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE nodes SET baseline_gpu_count = NULL, baseline_gpu_uuids_json = '[]', baseline_has_cpu_temp = 0
             WHERE id = ?1",
            params![node_id],
        )?;
        Ok(())
    }

    pub fn query_metric_history(
        &self,
        host: &str,
        metric: &str,
        gpu_index: Option<u32>,
        since_ts: i64,
        max_points: usize,
    ) -> Result<Vec<HistoryPoint>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut raw: Vec<(i64, f64)> = Vec::new();

        match metric {
            "cpu_temp_c" | "cpu_pct" | "mem_pct" | "latency_ms" => {
                let col = match metric {
                    "cpu_temp_c" => "cpu_temp_c",
                    "cpu_pct" => "cpu_pct",
                    "mem_pct" => "mem_pct",
                    "latency_ms" => "latency_ms",
                    _ => unreachable!(),
                };
                let sql = format!(
                    "SELECT ts, CAST({col} AS REAL) FROM host_samples
                     WHERE host = ?1 AND ts >= ?2 AND {col} IS NOT NULL
                     ORDER BY ts ASC"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params![host, since_ts], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
                })?;
                for r in rows {
                    raw.push(r?);
                }
            }
            "gpu_temp_c" | "gpu_hotspot_temp_c" | "gpu_util_pct" | "gpu_vram_pct"
            | "gpu_power_watts" => {
                let col = match metric {
                    "gpu_temp_c" => "temp_c",
                    "gpu_hotspot_temp_c" => "hotspot_temp_c",
                    "gpu_util_pct" => "util_pct",
                    "gpu_vram_pct" => "vram_pct",
                    "gpu_power_watts" => "power_watts",
                    _ => unreachable!(),
                };
                let idx = gpu_index.unwrap_or(0) as i64;
                let sql = format!(
                    "SELECT ts, {col} FROM gpu_samples
                     WHERE host = ?1 AND gpu_index = ?2 AND ts >= ?3 AND {col} IS NOT NULL
                     ORDER BY ts ASC"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params![host, idx, since_ts], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
                })?;
                for r in rows {
                    raw.push(r?);
                }
            }
            _ => {
                return Err(StorageError::Validation(format!(
                    "unknown metric '{metric}'; valid metrics: cpu_temp_c, cpu_pct, mem_pct, latency_ms, gpu_temp_c, gpu_hotspot_temp_c, gpu_util_pct, gpu_vram_pct, gpu_power_watts"
                )));
            }
        }

        // Downsample cleanly by averaging buckets when raw points exceed max_points
        let cap = max_points.clamp(10, 1000);
        let sampled: Vec<(i64, f64)> = if raw.len() <= cap {
            raw
        } else {
            let chunk = (raw.len() as f64 / cap as f64).ceil() as usize;
            raw.chunks(chunk.max(1))
                .map(|c| {
                    let ts = c[c.len() / 2].0;
                    let avg = c.iter().map(|(_, v)| *v).sum::<f64>() / c.len() as f64;
                    (ts, (avg * 10.0).round() / 10.0)
                })
                .collect()
        };

        Ok(sampled
            .into_iter()
            .filter_map(|(ts, value)| {
                DateTime::from_timestamp(ts, 0).map(|dt| HistoryPoint { ts: dt, value })
            })
            .collect())
    }

    pub fn prune_old_samples(&self, cutoff_ts: i64) -> Result<usize, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n1 = conn.execute("DELETE FROM host_samples WHERE ts < ?1", params![cutoff_ts])?;
        let n2 = conn.execute("DELETE FROM gpu_samples WHERE ts < ?1", params![cutoff_ts])?;
        Ok(n1 + n2)
    }

    // ---------- Alerts & Silences ----------

    pub fn list_alerts(
        &self,
        state_filter: Option<AlertState>,
        host_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AlertEvent>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut sql = String::from(
            "SELECT id, fingerprint, host, device, kind, severity, state, metric,
                    value, threshold, message, started_at, last_seen_at, resolved_at, silenced
             FROM alerts WHERE 1=1",
        );
        if let Some(st) = state_filter {
            let s = match st {
                AlertState::Firing => "firing",
                AlertState::Resolved => "resolved",
            };
            sql.push_str(&format!(" AND state = '{s}'"));
        }
        if host_filter.is_some() {
            sql.push_str(" AND host = ?1");
        }
        sql.push_str(&format!(
            " ORDER BY CASE state WHEN 'firing' THEN 0 ELSE 1 END, last_seen_at DESC LIMIT {}",
            limit.clamp(1, 500)
        ));

        let mut stmt = conn.prepare(&sql)?;
        let rows = if let Some(h) = host_filter {
            stmt.query_map(params![h], map_alert_row)?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            stmt.query_map([], map_alert_row)?
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(rows)
    }

    pub fn get_firing_alerts_with_notify_ts(&self) -> Result<Vec<FiringAlertRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, fingerprint, host, device, kind, severity, state, metric,
                    value, threshold, message, started_at, last_seen_at, resolved_at, silenced,
                    last_notified_at
             FROM alerts WHERE state = 'firing'",
        )?;
        let rows = stmt.query_map([], |r| {
            let alert = map_alert_row(r)?;
            let last_notified: Option<String> = r.get(15)?;
            Ok(FiringAlertRecord {
                alert,
                last_notified_at: last_notified.map(|s| parse_dt(&s)),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_firing_alert(
        &self,
        fingerprint: &str,
        host: &str,
        device: Option<&str>,
        kind: AlertConditionKind,
        severity: AlertSeverity,
        metric: &str,
        value: Option<f64>,
        threshold: Option<f64>,
        message: &str,
        silenced: bool,
        now: DateTime<Utc>,
    ) -> Result<(AlertEvent, bool), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let existing: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, state FROM alerts WHERE fingerprint = ?1",
                params![fingerprint],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let sev_str = match severity {
            AlertSeverity::Warning => "warning",
            AlertSeverity::Critical => "critical",
        };
        let now_str = now.to_rfc3339();
        let newly_fired = match existing {
            None => {
                conn.execute(
                    "INSERT INTO alerts (
                        fingerprint, host, device, kind, severity, state, metric,
                        value, threshold, message, started_at, last_seen_at, resolved_at, silenced
                     ) VALUES (?1, ?2, ?3, ?4, ?5, 'firing', ?6, ?7, ?8, ?9, ?10, ?10, NULL, ?11)",
                    params![
                        fingerprint,
                        host,
                        device,
                        kind.as_str(),
                        sev_str,
                        metric,
                        value,
                        threshold,
                        message,
                        now_str,
                        silenced as i64
                    ],
                )?;
                true
            }
            Some((id, state)) => {
                let transitioned = state != "firing";
                if transitioned {
                    conn.execute(
                        "UPDATE alerts SET
                            severity = ?1, state = 'firing', value = ?2, threshold = ?3,
                            message = ?4, started_at = ?5, last_seen_at = ?5,
                            resolved_at = NULL, silenced = ?6
                         WHERE id = ?7",
                        params![
                            sev_str,
                            value,
                            threshold,
                            message,
                            now_str,
                            silenced as i64,
                            id
                        ],
                    )?;
                } else {
                    conn.execute(
                        "UPDATE alerts SET
                            severity = ?1, value = ?2, threshold = ?3,
                            message = ?4, last_seen_at = ?5, silenced = ?6
                         WHERE id = ?7",
                        params![
                            sev_str,
                            value,
                            threshold,
                            message,
                            now_str,
                            silenced as i64,
                            id
                        ],
                    )?;
                }
                transitioned
            }
        };

        let alert = conn.query_row(
            "SELECT id, fingerprint, host, device, kind, severity, state, metric,
                    value, threshold, message, started_at, last_seen_at, resolved_at, silenced
             FROM alerts WHERE fingerprint = ?1",
            params![fingerprint],
            map_alert_row,
        )?;
        Ok((alert, newly_fired))
    }

    pub fn mark_alert_notified(&self, id: i64, now: DateTime<Utc>) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE alerts SET last_notified_at = ?1 WHERE id = ?2",
            params![now.to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn resolve_alert(
        &self,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<AlertEvent>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let now_str = now.to_rfc3339();
        let changed = conn.execute(
            "UPDATE alerts SET state = 'resolved', resolved_at = ?1, last_seen_at = ?1
             WHERE fingerprint = ?2 AND state = 'firing'",
            params![now_str, fingerprint],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let alert = conn.query_row(
            "SELECT id, fingerprint, host, device, kind, severity, state, metric,
                    value, threshold, message, started_at, last_seen_at, resolved_at, silenced
             FROM alerts WHERE fingerprint = ?1",
            params![fingerprint],
            map_alert_row,
        )?;
        Ok(Some(alert))
    }

    pub fn create_silence(
        &self,
        req: &CreateSilenceRequest,
        created_by: &str,
        now: DateTime<Utc>,
    ) -> Result<SilenceRecord, StorageError> {
        let mins = req.duration_minutes.clamp(1, 43_200) as i64;
        let ends = now + Duration::minutes(mins);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO silences (host, kind, reason, created_by, starts_at, ends_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                req.host.as_deref(),
                req.kind.map(|k| k.as_str()),
                req.reason.trim(),
                created_by,
                now.to_rfc3339(),
                ends.to_rfc3339()
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(SilenceRecord {
            id,
            host: req.host.clone(),
            kind: req.kind,
            reason: req.reason.trim().to_string(),
            created_by: created_by.to_string(),
            starts_at: now,
            ends_at: ends,
        })
    }

    pub fn list_active_silences(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<SilenceRecord>, StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, host, kind, reason, created_by, starts_at, ends_at
             FROM silences WHERE ends_at > ?1 ORDER BY ends_at ASC",
        )?;
        let rows = stmt.query_map(params![now.to_rfc3339()], |r| {
            let kind_str: Option<String> = r.get(2)?;
            Ok(SilenceRecord {
                id: r.get(0)?,
                host: r.get(1)?,
                kind: kind_str.as_deref().and_then(parse_kind),
                reason: r.get(3)?,
                created_by: r.get(4)?,
                starts_at: parse_dt(&r.get::<_, String>(5)?),
                ends_at: parse_dt(&r.get::<_, String>(6)?),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_silence(&self, id: i64) -> Result<(), StorageError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute("DELETE FROM silences WHERE id = ?1", params![id])?;
        if changed == 0 {
            return Err(StorageError::NotFound(format!("silence id {id}")));
        }
        Ok(())
    }
}

fn map_user_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserView> {
    let role_str: String = r.get(2)?;
    let role = if role_str == "admin" {
        UserRole::Admin
    } else {
        UserRole::Viewer
    };
    Ok(UserView {
        id: r.get(0)?,
        username: r.get(1)?,
        role,
        permissions: UserPermissions {
            view_dashboard: r.get::<_, i64>(3)? != 0,
            manage_silences: r.get::<_, i64>(4)? != 0,
            manage_alarms: r.get::<_, i64>(5)? != 0,
            manage_telegram: r.get::<_, i64>(6)? != 0,
            manage_nodes: r.get::<_, i64>(7)? != 0,
            manage_users: r.get::<_, i64>(8)? != 0,
        },
        created_at: parse_dt(&r.get::<_, String>(9)?),
        updated_at: parse_dt(&r.get::<_, String>(10)?),
    })
}

fn map_node_config_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<NodeConfigEntry> {
    let tags_json: String = r.get(4)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    Ok(NodeConfigEntry {
        id: r.get(0)?,
        name: r.get(1)?,
        url: r.get(2)?,
        enabled: r.get::<_, i64>(3)? != 0,
        tags,
        poll_interval_sec: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        created_at: parse_dt(&r.get::<_, String>(6)?),
        updated_at: parse_dt(&r.get::<_, String>(7)?),
    })
}

fn map_node_runtime_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredNodeRuntime> {
    let config = map_node_config_row(r)?;
    let baseline_gpu_count: Option<i64> = r.get(8)?;
    let baseline_uuids_json: String = r.get(9)?;
    let baseline_has_cpu_temp: i64 = r.get(10)?;
    let last_seen_at: Option<String> = r.get(11)?;
    let last_latency_ms: Option<i64> = r.get(12)?;
    let consecutive_failures: i64 = r.get(13)?;
    let first_failure_at: Option<String> = r.get(14)?;
    let last_error: Option<String> = r.get(15)?;
    let snap_json: Option<String> = r.get(16)?;

    Ok(StoredNodeRuntime {
        config,
        baseline_gpu_count: baseline_gpu_count.map(|v| v as u32),
        baseline_gpu_uuids: serde_json::from_str(&baseline_uuids_json).unwrap_or_default(),
        baseline_has_cpu_temp: baseline_has_cpu_temp != 0,
        last_seen_at: last_seen_at.map(|s| parse_dt(&s)),
        last_latency_ms: last_latency_ms.map(|v| v as u64),
        consecutive_failures: consecutive_failures.max(0) as u32,
        first_failure_at: first_failure_at.map(|s| parse_dt(&s)),
        last_error,
        latest_snapshot: snap_json.and_then(|j| serde_json::from_str(&j).ok()),
    })
}

fn map_alert_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertEvent> {
    let kind_str: String = r.get(4)?;
    let sev_str: String = r.get(5)?;
    let state_str: String = r.get(6)?;
    let resolved_at: Option<String> = r.get(13)?;
    Ok(AlertEvent {
        id: r.get(0)?,
        fingerprint: r.get(1)?,
        host: r.get(2)?,
        device: r.get(3)?,
        kind: parse_kind(&kind_str).unwrap_or(AlertConditionKind::SensorError),
        severity: if sev_str == "critical" {
            AlertSeverity::Critical
        } else {
            AlertSeverity::Warning
        },
        state: if state_str == "firing" {
            AlertState::Firing
        } else {
            AlertState::Resolved
        },
        metric: r.get(7)?,
        value: r.get(8)?,
        threshold: r.get(9)?,
        message: r.get(10)?,
        started_at: parse_dt(&r.get::<_, String>(11)?),
        last_seen_at: parse_dt(&r.get::<_, String>(12)?),
        resolved_at: resolved_at.map(|s| parse_dt(&s)),
        silenced: r.get::<_, i64>(14)? != 0,
    })
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn parse_kind(s: &str) -> Option<AlertConditionKind> {
    match s {
        "cpu_temp" => Some(AlertConditionKind::CpuTemp),
        "gpu_temp" => Some(AlertConditionKind::GpuTemp),
        "gpu_hotspot_temp" => Some(AlertConditionKind::GpuHotspotTemp),
        "cpu_usage" => Some(AlertConditionKind::CpuUsage),
        "memory_usage" => Some(AlertConditionKind::MemoryUsage),
        "gpu_usage_high" => Some(AlertConditionKind::GpuUsageHigh),
        "gpu_usage_idle" => Some(AlertConditionKind::GpuUsageIdle),
        "gpu_vram_usage" => Some(AlertConditionKind::GpuVramUsage),
        "host_offline" => Some(AlertConditionKind::HostOffline),
        "sensor_error" => Some(AlertConditionKind::SensorError),
        "hardware_dropped" => Some(AlertConditionKind::HardwareDropped),
        "stale_telemetry" => Some(AlertConditionKind::StaleTelemetry),
        _ => None,
    }
}
