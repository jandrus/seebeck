use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rand::RngCore;
use seebeck_protocol::{UserRole, UserView};
use sha2::{Digest, Sha256};

pub const SESSION_COOKIE_NAME: &str = "seebeck_session";
pub const SESSION_TTL_DAYS: i64 = 14;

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

pub fn hash_password(password: &str) -> Result<String, String> {
    if password.len() < 4 {
        return Err("Password must be at least 4 characters long".into());
    }
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("failed to hash password: {e}"))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn generate_session_token() -> (String, String) {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let raw = hex::encode(bytes);
    let hash = hash_session_token(&raw);
    (raw, hash)
}

pub fn hash_session_token(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn extract_session_cookie(cookie_header: Option<&str>) -> Option<String> {
    let header = cookie_header?;
    for pair in header.split(';') {
        let trimmed = pair.trim();
        if let Some(val) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
            let v = val.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}
