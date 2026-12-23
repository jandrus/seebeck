use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::schema::DateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    Admin,
    Viewer,
}

impl UserRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Viewer => "viewer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UserPermissions {
    pub view_dashboard: bool,
    pub manage_silences: bool,
    pub manage_alarms: bool,
    /// Every way alerts are sent: Telegram and email.
    pub manage_telegram: bool,
    pub manage_nodes: bool,
    pub manage_users: bool,
}

impl UserPermissions {
    pub fn admin_all() -> Self {
        Self {
            view_dashboard: true,
            manage_silences: true,
            manage_alarms: true,
            manage_telegram: true,
            manage_nodes: true,
            manage_users: true,
        }
    }

    /// True when every permission set here is also set in `other`.
    pub fn is_subset_of(&self, other: &Self) -> bool {
        (!self.view_dashboard || other.view_dashboard)
            && (!self.manage_silences || other.manage_silences)
            && (!self.manage_alarms || other.manage_alarms)
            && (!self.manage_telegram || other.manage_telegram)
            && (!self.manage_nodes || other.manage_nodes)
            && (!self.manage_users || other.manage_users)
    }

    pub fn viewer_default() -> Self {
        Self {
            view_dashboard: true,
            manage_silences: false,
            manage_alarms: false,
            manage_telegram: false,
            manage_nodes: false,
            manage_users: false,
        }
    }
}

/// Safe public view of a user account. Never includes password hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UserView {
    pub id: i64,
    pub username: String,
    pub role: UserRole,
    pub permissions: UserPermissions,
    #[schemars(with = "DateTime")]
    pub created_at: Timestamp,
    #[schemars(with = "DateTime")]
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default = "default_viewer")]
    pub role: UserRole,
    #[serde(default)]
    pub permissions: Option<UserPermissions>,
}

fn default_viewer() -> UserRole {
    UserRole::Viewer
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateUserRequest {
    #[serde(default)]
    pub role: Option<UserRole>,
    #[serde(default)]
    pub permissions: Option<UserPermissions>,
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BootstrapAdminRequest {
    /// Single-use code from the monitor's log or `sudo seebeck setup-code`.
    pub setup_code: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UserList {
    pub users: Vec<UserView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AuthStatus {
    pub authenticated: bool,
    pub allow_anonymous_view: bool,
    pub has_users: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<UserView>,
}
