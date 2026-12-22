use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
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
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AuthStatus {
    pub authenticated: bool,
    pub allow_anonymous_view: bool,
    pub has_users: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<UserView>,
}
