use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rand::{Rng, RngCore};
use seebeck_protocol::{UserPermissions, UserRole, UserView};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::storage::StorageError;

pub const SESSION_COOKIE_NAME: &str = "seebeck_session";
pub const SESSION_TTL_DAYS: i64 = 14;
pub const MIN_PASSWORD_CHARS: usize = 8;
const MAX_PASSWORD_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    ViewDashboard,
    ManageSilences,
    ManageAlarms,
    ManageTelegram,
    ManageNodes,
    ManageUsers,
}

pub fn has_permission(user: &UserView, perm: Permission) -> bool {
    if user.role == UserRole::Admin {
        return true;
    }
    match perm {
        Permission::ViewDashboard => user.permissions.view_dashboard,
        Permission::ManageSilences => user.permissions.manage_silences,
        Permission::ManageAlarms => user.permissions.manage_alarms,
        Permission::ManageTelegram => user.permissions.manage_telegram,
        Permission::ManageNodes => user.permissions.manage_nodes,
        Permission::ManageUsers => user.permissions.manage_users,
    }
}

/// Who is changing a user account.
#[derive(Debug, Clone, Copy)]
pub enum Actor<'a> {
    /// The command line, which already needs write access to the database.
    Local,
    User(&'a UserView),
}

impl Actor<'_> {
    /// Whether this actor may edit, reset or delete `target`.
    ///
    /// Resetting a password takes over the account, so nobody may manage an account
    /// that can do more than they can.
    pub fn may_manage(&self, target: &UserView) -> Result<(), StorageError> {
        self.check(
            target.role,
            &target.permissions,
            "manage an account with permissions you do not have",
        )
    }

    /// Whether this actor may give someone this role and these permissions.
    pub fn may_assign(
        &self,
        role: UserRole,
        permissions: &UserPermissions,
    ) -> Result<(), StorageError> {
        self.check(role, permissions, "grant permissions you do not have")
    }

    fn check(
        &self,
        role: UserRole,
        permissions: &UserPermissions,
        action: &str,
    ) -> Result<(), StorageError> {
        let actor = match self {
            Self::Local => return Ok(()),
            Self::User(u) => u,
        };
        if actor.role == UserRole::Admin {
            return Ok(());
        }
        if role == UserRole::Admin {
            return Err(StorageError::Forbidden(
                "Only an administrator can create or change an administrator".into(),
            ));
        }
        if !permissions.is_subset_of(&actor.permissions) {
            return Err(StorageError::Forbidden(format!("You cannot {action}")));
        }
        Ok(())
    }
}

/// Hashes a password. This takes tens of milliseconds by design: keep it off async
/// worker threads and never hold the database while it runs.
pub fn hash_password(password: &str) -> Result<String, StorageError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(StorageError::Validation(format!(
            "Password must be at least {MIN_PASSWORD_CHARS} characters long"
        )));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(StorageError::Validation("Password is too long".into()));
    }
    Ok(argon2_hash(password))
}

fn argon2_hash(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 accepts any password with default parameters")
        .to_string()
}

/// Checks a password. With no hash, for an unknown user, it does the same work and
/// returns false, so timing does not reveal which names exist.
pub fn verify_password(password: &str, hash: Option<&str>) -> bool {
    static UNKNOWN_USER: LazyLock<String> = LazyLock::new(|| argon2_hash("unknown user"));
    if password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(hash.unwrap_or(&UNKNOWN_USER)) else {
        return false;
    };
    let matches = Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok();
    matches && hash.is_some()
}

pub fn generate_session_token() -> (String, String) {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let raw = hex::encode(bytes);
    let hash = hash_secret(&raw);
    (raw, hash)
}

/// Hash for high-entropy secrets such as session tokens. Not for passwords.
pub fn hash_secret(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

/// A code like `K7QF2-MXR9T`, without characters that look alike.
pub fn generate_setup_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let half = || -> String {
        (0..5)
            .map(|_| ALPHABET[OsRng.gen_range(0..ALPHABET.len())] as char)
            .collect()
    };
    format!("{}-{}", half(), half())
}

/// Ignores case, spaces and the dash, because people type these codes.
pub fn hash_setup_code(code: &str) -> String {
    let code: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    hash_secret(&code)
}

pub fn extract_session_cookie(cookie_header: Option<&str>) -> Option<String> {
    cookie_header?.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == SESSION_COOKIE_NAME && !value.trim().is_empty()).then(|| value.trim().to_string())
    })
}

/// Slows down password guessing from one address.
///
/// An attempt counts as failed when it starts and is forgiven when it succeeds, so
/// many parallel guesses cannot all slip in before the first one fails. Success
/// forgives only the attempts at the same account: otherwise anyone with an account
/// could sign in now and then to keep guessing at another.
#[derive(Default)]
pub struct LoginThrottle {
    attempts: Mutex<HashMap<IpAddr, Attempts>>,
}

struct Attempts {
    /// Failed attempts per account name.
    failed: HashMap<String, u32>,
    last: Instant,
}

impl LoginThrottle {
    /// Attempts allowed before the wait starts.
    pub const FREE_ATTEMPTS: u32 = 5;
    const MAX_WAIT: Duration = Duration::from_secs(300);
    const FORGET_AFTER: Duration = Duration::from_secs(900);

    /// Starts an attempt, or returns how long the caller must wait.
    pub fn begin(&self, addr: IpAddr, account: &str, now: Instant) -> Result<(), Duration> {
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        attempts.retain(|_, a| now.saturating_duration_since(a.last) < Self::FORGET_AFTER);
        let entry = attempts.entry(addr).or_insert(Attempts {
            failed: HashMap::new(),
            last: now,
        });
        let failed: u32 = entry.failed.values().sum();
        if failed >= Self::FREE_ATTEMPTS {
            let doublings = (failed - Self::FREE_ATTEMPTS).min(8);
            let wait = Duration::from_secs(5 << doublings).min(Self::MAX_WAIT);
            let left = wait.saturating_sub(now.saturating_duration_since(entry.last));
            if !left.is_zero() {
                return Err(left);
            }
        }
        *entry.failed.entry(account_key(account)).or_default() += 1;
        entry.last = now;
        Ok(())
    }

    pub fn succeeded(&self, addr: IpAddr, account: &str) {
        let mut attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = attempts.get_mut(&addr) {
            entry.failed.remove(&account_key(account));
        }
    }
}

/// Names that lead to the same account count together. Cut, as callers choose them.
fn account_key(name: &str) -> String {
    name.trim().to_lowercase().chars().take(64).collect()
}
