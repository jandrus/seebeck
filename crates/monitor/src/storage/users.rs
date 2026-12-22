use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use seebeck_protocol::{UserPermissions, UserRole, UserView};
use serde::{Deserialize, Serialize};

use super::{Result, Storage, StorageError, get_kv, is_unique_violation, parse_dt, set_kv};
use crate::auth::{
    Actor, SESSION_TTL_DAYS, generate_session_token, generate_setup_code, hash_secret,
    hash_setup_code,
};

const USER_COLUMNS: &str = "u.id, u.username, u.role, u.can_view_dashboard, u.can_manage_silences,
    u.can_manage_alarms, u.can_manage_telegram, u.can_manage_nodes, u.can_manage_users,
    u.created_at, u.updated_at";
const SETUP_CODE: &str = "setup_code";

pub struct NewUser {
    pub username: String,
    pub password_hash: String,
    pub role: UserRole,
    pub permissions: UserPermissions,
}

#[derive(Default)]
pub struct UserChange {
    pub role: Option<UserRole>,
    pub permissions: Option<UserPermissions>,
    pub password_hash: Option<String>,
    /// Session to keep when the password changes, so that users are not signed out by
    /// changing their own.
    pub keep_session: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredSetupCode {
    hash: String,
    expires_at: DateTime<Utc>,
}

impl Storage {
    pub fn user_count(&self) -> Result<i64> {
        count_users(&self.conn())
    }

    pub fn list_users(&self) -> Result<Vec<UserView>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare(&format!("SELECT {USER_COLUMNS} FROM users u ORDER BY u.id"))?;
        let rows = stmt.query_map([], map_user)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn create_user(
        &self,
        actor: Actor<'_>,
        user: &NewUser,
        now: DateTime<Utc>,
    ) -> Result<UserView> {
        self.transaction(|tx| {
            actor.may_assign(user.role, &user.permissions)?;
            insert_user(tx, user, now)
        })
    }

    pub fn update_user(
        &self,
        actor: Actor<'_>,
        id: i64,
        change: &UserChange,
        now: DateTime<Utc>,
    ) -> Result<UserView> {
        self.transaction(|tx| {
            let existing = user_by_id(tx, id)?;
            actor.may_manage(&existing)?;
            let role = change.role.unwrap_or(existing.role);
            let permissions = match role {
                UserRole::Admin => UserPermissions::admin_all(),
                UserRole::Viewer => change.permissions.unwrap_or(match existing.role {
                    // An admin has every permission, which must not outlive the role.
                    UserRole::Admin => UserPermissions::viewer_default(),
                    UserRole::Viewer => existing.permissions,
                }),
            };
            actor.may_assign(role, &permissions)?;
            if existing.role == UserRole::Admin && role != UserRole::Admin {
                keep_one_admin(tx, "demote")?;
            }

            tx.execute(
                "UPDATE users SET role = ?1, can_view_dashboard = ?2, can_manage_silences = ?3,
                                  can_manage_alarms = ?4, can_manage_telegram = ?5,
                                  can_manage_nodes = ?6, can_manage_users = ?7, updated_at = ?8,
                                  password_hash = COALESCE(?9, password_hash)
                 WHERE id = ?10",
                params![
                    role.as_str(),
                    permissions.view_dashboard,
                    permissions.manage_silences,
                    permissions.manage_alarms,
                    permissions.manage_telegram,
                    permissions.manage_nodes,
                    permissions.manage_users,
                    now.to_rfc3339(),
                    change.password_hash,
                    id,
                ],
            )?;
            if change.password_hash.is_some() {
                // A reset is how a stolen session is ended.
                let keep = change.keep_session.as_deref().map(hash_secret);
                tx.execute(
                    "DELETE FROM sessions WHERE user_id = ?1 AND token_hash IS NOT ?2",
                    params![id, keep],
                )?;
            }
            user_by_id(tx, id)
        })
    }

    pub fn delete_user(&self, actor: Actor<'_>, id: i64) -> Result<()> {
        self.transaction(|tx| {
            let existing = user_by_id(tx, id)?;
            actor.may_manage(&existing)?;
            if existing.role == UserRole::Admin {
                keep_one_admin(tx, "delete")?;
            }
            tx.execute("DELETE FROM users WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    // ---------- First administrator ----------

    /// Creates a code that lets a browser create the first administrator, replacing any
    /// earlier one. Only its hash is stored.
    pub fn issue_setup_code(&self, now: DateTime<Utc>, valid_for: Duration) -> Result<String> {
        let code = generate_setup_code();
        self.transaction(|tx| {
            if count_users(tx)? > 0 {
                return Err(already_set_up());
            }
            let stored = StoredSetupCode {
                hash: hash_setup_code(&code),
                expires_at: now + valid_for,
            };
            set_kv(tx, SETUP_CODE, &serde_json::to_string(&stored)?)
        })?;
        Ok(code)
    }

    /// Creates the first administrator. `setup_code` is needed unless the caller is
    /// local setup. The check and the insert are one transaction, so two requests
    /// cannot both succeed.
    pub fn create_first_admin(
        &self,
        username: &str,
        password_hash: &str,
        setup_code: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<UserView> {
        self.transaction(|tx| {
            if count_users(tx)? > 0 {
                return Err(already_set_up());
            }
            if let Some(code) = setup_code {
                let stored: Option<StoredSetupCode> =
                    get_kv(tx, SETUP_CODE)?.and_then(|s| serde_json::from_str(&s).ok());
                if !stored.is_some_and(|s| s.expires_at > now && s.hash == hash_setup_code(code)) {
                    return Err(StorageError::Forbidden(
                        "That setup code is wrong or has expired. Run `sudo seebeck setup-code` \
                         on the monitor for a new one."
                            .into(),
                    ));
                }
            }
            let user = insert_user(
                tx,
                &NewUser {
                    username: username.into(),
                    password_hash: password_hash.into(),
                    role: UserRole::Admin,
                    permissions: UserPermissions::admin_all(),
                },
                now,
            )?;
            tx.execute(
                "DELETE FROM kv_settings WHERE key = ?1",
                params![SETUP_CODE],
            )?;
            Ok(user)
        })
    }

    // ---------- Sessions ----------

    pub fn password_hash_of(&self, username: &str) -> Result<Option<(i64, String)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, password_hash FROM users WHERE username = ?1",
                params![username.trim()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Starts a session, unless the password changed since `password_hash` was checked.
    pub fn create_session(
        &self,
        user_id: i64,
        password_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<(UserView, String)>> {
        let (raw_token, token_hash) = generate_session_token();
        self.transaction(|tx| {
            let created = tx.execute(
                "INSERT INTO sessions (token_hash, user_id, created_at, expires_at)
                 SELECT ?1, id, ?2, ?3 FROM users WHERE id = ?4 AND password_hash = ?5",
                params![
                    token_hash,
                    now.to_rfc3339(),
                    (now + Duration::days(SESSION_TTL_DAYS)).to_rfc3339(),
                    user_id,
                    password_hash
                ],
            )?;
            if created == 0 {
                return Ok(None);
            }
            Ok(Some((user_by_id(tx, user_id)?, raw_token.clone())))
        })
    }

    pub fn get_session_user(
        &self,
        raw_token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<UserView>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {USER_COLUMNS} FROM sessions s JOIN users u ON u.id = s.user_id
                     WHERE s.token_hash = ?1 AND s.expires_at > ?2"
                ),
                params![hash_secret(raw_token), now.to_rfc3339()],
                map_user,
            )
            .optional()?)
    }

    pub fn delete_session(&self, raw_token: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM sessions WHERE token_hash = ?1",
            params![hash_secret(raw_token)],
        )?;
        Ok(())
    }
}

fn already_set_up() -> StorageError {
    StorageError::Conflict("an administrator already exists".into())
}

fn count_users(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?)
}

fn keep_one_admin(conn: &Connection, action: &str) -> Result<()> {
    let admins: i64 =
        conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| {
            r.get(0)
        })?;
    if admins <= 1 {
        return Err(StorageError::Conflict(format!(
            "cannot {action} the last remaining admin user"
        )));
    }
    Ok(())
}

fn insert_user(conn: &Connection, user: &NewUser, now: DateTime<Utc>) -> Result<UserView> {
    let username = user.username.trim();
    if username.is_empty() || username.len() > 64 {
        return Err(StorageError::Validation(
            "username must be 1 to 64 characters".into(),
        ));
    }
    let p = match user.role {
        UserRole::Admin => UserPermissions::admin_all(),
        UserRole::Viewer => user.permissions,
    };
    conn.execute(
        "INSERT INTO users (username, password_hash, role, can_view_dashboard,
                            can_manage_silences, can_manage_alarms, can_manage_telegram,
                            can_manage_nodes, can_manage_users, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![
            username,
            user.password_hash,
            user.role.as_str(),
            p.view_dashboard,
            p.manage_silences,
            p.manage_alarms,
            p.manage_telegram,
            p.manage_nodes,
            p.manage_users,
            now.to_rfc3339(),
        ],
    )
    .map_err(|e| {
        if is_unique_violation(&e) {
            StorageError::Conflict(format!("user '{username}' already exists"))
        } else {
            e.into()
        }
    })?;
    user_by_id(conn, conn.last_insert_rowid())
}

fn user_by_id(conn: &Connection, id: i64) -> Result<UserView> {
    conn.query_row(
        &format!("SELECT {USER_COLUMNS} FROM users u WHERE u.id = ?1"),
        params![id],
        map_user,
    )
    .optional()?
    .ok_or_else(|| StorageError::NotFound(format!("user id {id}")))
}

fn map_user(r: &Row<'_>) -> rusqlite::Result<UserView> {
    Ok(UserView {
        id: r.get(0)?,
        username: r.get(1)?,
        role: match r.get::<_, String>(2)?.as_str() {
            "admin" => UserRole::Admin,
            _ => UserRole::Viewer,
        },
        permissions: UserPermissions {
            view_dashboard: r.get(3)?,
            manage_silences: r.get(4)?,
            manage_alarms: r.get(5)?,
            manage_telegram: r.get(6)?,
            manage_nodes: r.get(7)?,
            manage_users: r.get(8)?,
        },
        created_at: parse_dt(&r.get::<_, String>(9)?),
        updated_at: parse_dt(&r.get::<_, String>(10)?),
    })
}
