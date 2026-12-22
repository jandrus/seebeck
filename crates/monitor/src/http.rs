use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use schemars::schema_for;
use seebeck_protocol::{
    AccessSettings, AlarmPolicy, AlertState, AuthStatus, BootstrapAdminRequest,
    CreateSilenceRequest, CreateUserRequest, FleetSummary, GpuVendor, HostDetail, LoginRequest,
    MetricHistoryResponse, MonitorHealth, NodeConfigUpsert, ProbeNodeRequest,
    TelegramSettingsUpdate, UpdateUserRequest, UserView,
};
use serde::Deserialize;
use std::sync::Arc;

use crate::auth::{
    Permission, SESSION_COOKIE_NAME, SESSION_TTL_DAYS, extract_session_cookie, has_permission,
};
use crate::core::MonitorCore;
use crate::mcp::{MCP_PROTOCOL_VERSION, McpServer};
use crate::storage::StorageError;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct WebAssets;

#[derive(Clone)]
pub struct MonitorHttpState {
    pub core: Arc<MonitorCore>,
    pub enable_streamable_mcp: bool,
}

pub fn build_router(state: MonitorHttpState) -> Router {
    let mut router = Router::new()
        // Auth & Session
        .route("/api/v1/auth/status", get(get_auth_status))
        .route("/api/v1/auth/bootstrap", post(post_bootstrap_admin))
        .route("/api/v1/auth/login", post(post_login))
        .route("/api/v1/auth/logout", post(post_logout))
        // Read-only Telemetry & Fleet APIs
        .route("/api/v1/health", get(get_health))
        .route("/api/v1/summary", get(get_summary))
        .route("/api/v1/hosts", get(get_hosts))
        .route("/api/v1/hosts/{host}", get(get_host_detail))
        .route("/api/v1/hosts/{host}/history", get(get_host_history))
        .route("/api/v1/gpus", get(get_gpus))
        .route("/api/v1/alerts", get(get_alerts))
        .route("/api/v1/silences", get(get_silences).post(post_silence))
        .route("/api/v1/silences/{id}", delete(delete_silence))
        // Settings (Redacted GET + RBAC-gated PUT/POST/DELETE)
        .route("/api/v1/settings", get(get_settings))
        .route("/api/v1/settings/access", put(put_access_settings))
        .route("/api/v1/settings/alarms", put(put_alarm_policy))
        .route(
            "/api/v1/settings/hosts/{host}/alarms",
            put(put_host_override).delete(delete_host_override),
        )
        .route("/api/v1/settings/telegram", put(put_telegram_settings))
        .route("/api/v1/settings/telegram/test", post(post_telegram_test))
        // Node Management (RBAC: manage_nodes)
        .route("/api/v1/nodes", post(post_node))
        .route("/api/v1/nodes/probe", post(post_probe_node))
        .route("/api/v1/nodes/{id}", put(put_node).delete(delete_node))
        .route(
            "/api/v1/nodes/{id}/reset-baseline",
            post(post_reset_baseline),
        )
        // Users & Permissions Management (RBAC: manage_users / admin)
        .route("/api/v1/users", get(get_users).post(post_user))
        .route("/api/v1/users/{id}", put(put_user).delete(delete_user))
        // Agent Self-Discovery
        .route("/llms.txt", get(get_llms_txt))
        .route("/llms-full.txt", get(get_llms_full_txt))
        .route("/openapi.json", get(get_openapi_json));

    if state.enable_streamable_mcp {
        router = router.route("/mcp", post(post_streamable_mcp));
    }

    router.fallback(serve_web_ui).with_state(state)
}

// ---------- Auth & RBAC Helpers ----------

fn resolve_user(core: &MonitorCore, headers: &HeaderMap) -> Result<Option<UserView>, ApiError> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let Some(token) = extract_session_cookie(cookie) else {
        return Ok(None);
    };
    core.session_user(&token).map_err(ApiError::from)
}

fn require_view_access(
    core: &MonitorCore,
    headers: &HeaderMap,
) -> Result<Option<UserView>, ApiError> {
    let user = resolve_user(core, headers)?;
    if let Some(u) = user {
        if has_permission(&u, Permission::ViewDashboard) {
            return Ok(Some(u));
        }
        return Err(ApiError::forbidden("User lacks view_dashboard permission"));
    }
    let access = core.storage.get_access_settings()?;
    if access.allow_anonymous_view {
        Ok(None)
    } else {
        Err(ApiError::unauthorized("Sign in required to view dashboard"))
    }
}

fn require_permission(
    core: &MonitorCore,
    headers: &HeaderMap,
    perm: Permission,
) -> Result<UserView, ApiError> {
    // Reject cross-site mutating browser requests (CSRF defense)
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && sfs == "cross-site"
    {
        return Err(ApiError::forbidden("Cross-site requests are rejected"));
    }
    let Some(user) = resolve_user(core, headers)? else {
        return Err(ApiError::unauthorized("Sign in required"));
    };
    if !has_permission(&user, perm) {
        return Err(ApiError::forbidden(format!(
            "User '{}' does not have {:?} permission",
            user.username, perm
        )));
    }
    Ok(user)
}

fn session_set_cookie(token: &str) -> HeaderValue {
    let max_age = SESSION_TTL_DAYS * 86_400;
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}"
    ))
    .unwrap()
}

fn session_clear_cookie() -> HeaderValue {
    HeaderValue::from_static("seebeck_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")
}

// ---------- Auth Handlers ----------

async fn get_auth_status(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<AuthStatus>, ApiError> {
    let user = resolve_user(&state.core, &headers)?;
    let access = state.core.storage.get_access_settings()?;
    let has_users = state.core.storage.user_count()? > 0;
    Ok(Json(AuthStatus {
        authenticated: user.is_some(),
        allow_anonymous_view: access.allow_anonymous_view,
        has_users,
        user,
    }))
}

async fn post_bootstrap_admin(
    State(state): State<MonitorHttpState>,
    Json(req): Json<BootstrapAdminRequest>,
) -> Result<Response, ApiError> {
    let (user, token) = state.core.bootstrap_initial_admin(&req)?;
    let mut resp = (StatusCode::CREATED, Json(user)).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, session_set_cookie(&token));
    Ok(resp)
}

async fn post_login(
    State(state): State<MonitorHttpState>,
    Json(req): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let Some((user, token)) = state.core.login(&req.username, &req.password)? else {
        return Err(ApiError::unauthorized("Invalid username or password"));
    };
    let mut resp = (StatusCode::OK, Json(user)).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, session_set_cookie(&token));
    Ok(resp)
}

async fn post_logout(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(tok) =
        extract_session_cookie(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))
    {
        let _ = state.core.logout(&tok);
    }
    let mut resp = (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, session_clear_cookie());
    Ok(resp)
}

// ---------- Read Telemetry Handlers ----------

async fn get_health(
    State(state): State<MonitorHttpState>,
) -> Result<Json<MonitorHealth>, ApiError> {
    Ok(Json(state.core.health()?))
}

async fn get_summary(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<FleetSummary>, ApiError> {
    require_view_access(&state.core, &headers)?;
    Ok(Json(state.core.fleet_summary()?))
}

async fn get_hosts(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_view_access(&state.core, &headers)?;
    let summary = state.core.fleet_summary()?;
    Ok(Json(serde_json::json!({ "hosts": summary.hosts })))
}

async fn get_host_detail(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
) -> Result<Json<HostDetail>, ApiError> {
    require_view_access(&state.core, &headers)?;
    Ok(Json(state.core.inspect_host(&host)?))
}

#[derive(Deserialize)]
struct HistoryQuery {
    metric: String,
    gpu_index: Option<u32>,
    window: Option<String>,
    points: Option<usize>,
}

async fn get_host_history(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
    Query(q): Query<HistoryQuery>,
) -> Result<Json<MetricHistoryResponse>, ApiError> {
    require_view_access(&state.core, &headers)?;
    let window = q.window.as_deref().unwrap_or("1h");
    let points = q.points.unwrap_or(120);
    Ok(Json(state.core.query_history(
        &host,
        &q.metric,
        q.gpu_index,
        window,
        points,
    )?))
}

#[derive(Deserialize)]
struct GpuQuery {
    host: Option<String>,
    vendor: Option<String>,
}

async fn get_gpus(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Query(q): Query<GpuQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_view_access(&state.core, &headers)?;
    let vendor = q
        .vendor
        .as_deref()
        .and_then(|v| match v.to_ascii_lowercase().as_str() {
            "nvidia" => Some(GpuVendor::Nvidia),
            "amd" => Some(GpuVendor::Amd),
            "intel" => Some(GpuVendor::Intel),
            _ => None,
        });
    let gpus = state.core.list_gpus(q.host.as_deref(), vendor)?;
    Ok(Json(serde_json::json!({ "gpus": gpus })))
}

#[derive(Deserialize)]
struct AlertsQuery {
    state: Option<String>,
    host: Option<String>,
    limit: Option<usize>,
}

async fn get_alerts(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_view_access(&state.core, &headers)?;
    let st = match q.state.as_deref().unwrap_or("all") {
        "firing" => Some(AlertState::Firing),
        "resolved" => Some(AlertState::Resolved),
        _ => None,
    };
    let alerts = state
        .core
        .list_alerts(st, q.host.as_deref(), q.limit.unwrap_or(100))?;
    Ok(Json(serde_json::json!({ "alerts": alerts })))
}

async fn get_silences(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_view_access(&state.core, &headers)?;
    let silences = state.core.list_silences()?;
    Ok(Json(serde_json::json!({ "silences": silences })))
}

async fn post_silence(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<CreateSilenceRequest>,
) -> Result<(StatusCode, Json<seebeck_protocol::SilenceRecord>), ApiError> {
    let user = require_permission(&state.core, &headers, Permission::ManageSilences)?;
    let rec = state.core.create_silence(&req, &user.username)?;
    Ok((StatusCode::CREATED, Json(rec)))
}

async fn delete_silence(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageSilences)?;
    state.core.delete_silence(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Settings & Node Config Handlers ----------

async fn get_settings(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<seebeck_protocol::MonitorSettingsView>, ApiError> {
    require_view_access(&state.core, &headers)?;
    Ok(Json(state.core.get_settings_redacted()?))
}

async fn put_access_settings(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<AccessSettings>,
) -> Result<Json<AccessSettings>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageUsers)?;
    Ok(Json(state.core.update_access_settings(&req)?))
}

async fn put_alarm_policy(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<AlarmPolicy>,
) -> Result<Json<AlarmPolicy>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageAlarms)?;
    Ok(Json(state.core.update_alarm_policy(&req)?))
}

async fn put_host_override(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
    Json(req): Json<AlarmPolicy>,
) -> Result<StatusCode, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageAlarms)?;
    state.core.update_host_alarm_override(&host, &req)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_host_override(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(host): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageAlarms)?;
    state.core.clear_host_alarm_override(&host)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn put_telegram_settings(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<TelegramSettingsUpdate>,
) -> Result<Json<seebeck_protocol::TelegramSettingsView>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageTelegram)?;
    Ok(Json(state.core.update_telegram(&req)?))
}

async fn post_telegram_test(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageTelegram)?;
    let msg = state
        .core
        .test_telegram()
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(serde_json::json!({ "ok": true, "message": msg })))
}

async fn post_node(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<NodeConfigUpsert>,
) -> Result<(StatusCode, Json<seebeck_protocol::NodeConfigEntry>), ApiError> {
    require_permission(&state.core, &headers, Permission::ManageNodes)?;
    let entry = state.core.upsert_node(None, &req)?;
    Ok((StatusCode::CREATED, Json(entry)))
}

async fn put_node(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<NodeConfigUpsert>,
) -> Result<Json<seebeck_protocol::NodeConfigEntry>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageNodes)?;
    Ok(Json(state.core.upsert_node(Some(id), &req)?))
}

async fn delete_node(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageNodes)?;
    state.core.delete_node(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_reset_baseline(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageNodes)?;
    state.core.reset_node_baseline(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_probe_node(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<ProbeNodeRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageNodes)?;
    let (snap, latency_ms) = state
        .core
        .probe_node_url(&req.url)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(serde_json::json!({
        "ok": true,
        "latency_ms": latency_ms,
        "snapshot": snap
    })))
}

// ---------- Users & Permissions Handlers ----------

async fn get_users(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageUsers)?;
    let users = state.core.list_users()?;
    Ok(Json(serde_json::json!({ "users": users })))
}

async fn post_user(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(req): Json<CreateUserRequest>,
) -> Result<(StatusCode, Json<UserView>), ApiError> {
    require_permission(&state.core, &headers, Permission::ManageUsers)?;
    let user = state.core.create_user(&req)?;
    Ok((StatusCode::CREATED, Json(user)))
}

async fn put_user(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<UpdateUserRequest>,
) -> Result<Json<UserView>, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageUsers)?;
    Ok(Json(state.core.update_user(id, &req)?))
}

async fn delete_user(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    require_permission(&state.core, &headers, Permission::ManageUsers)?;
    state.core.delete_user(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Agent Self-Discovery & Optional Streamable MCP ----------

async fn get_llms_txt() -> impl IntoResponse {
    let body = "# Seebeck\n\n\
> Agent-first, zero-Docker Linux hardware fleet monitor aggregating strictly read-only HTTP GET `seebeck-node` agents across Intel/AMD CPUs and NVIDIA/AMD/mixed GPUs.\n\n\
## Read-Only Agent Endpoints\n\n\
- [Fleet Summary](/api/v1/summary): Token-efficient anomaly-first overview of all hosts, GPUs, and active alerts.\n\
- [Host List](/api/v1/hosts): Per-host rollup metrics and status.\n\
- [GPU Inventory](/api/v1/gpus): Fleet-wide NVIDIA & AMD GPU live telemetry.\n\
- [Alerts](/api/v1/alerts?state=firing): Firing and historical thermal, utilization, offline, and sensor-error alerts.\n\
- [Health](/api/v1/health): Monitor health and database status.\n\
- [OpenAPI 3.1 Spec](/openapi.json): Machine-readable API schema.\n\
- [Full Agent Guide](/llms-full.txt): Extended markdown API and CLI usage guide.\n";
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/markdown; charset=utf-8"),
        )],
        body,
    )
}

async fn get_llms_full_txt() -> impl IntoResponse {
    let body = include_str!("../../../skills/seebeck/SKILL.md");
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/markdown; charset=utf-8"),
        )],
        body,
    )
}

async fn get_openapi_json() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "openapi": "3.1.1",
        "info": {
            "title": "Seebeck Monitor API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Fleet hardware monitoring API for humans and AI agents."
        },
        "paths": {
            "/api/v1/summary": {
                "get": {
                    "summary": "Anomaly-first fleet summary",
                    "responses": {
                        "200": {
                            "description": "FleetSummary",
                            "content": { "application/json": { "schema": schema_for!(FleetSummary) } }
                        }
                    }
                }
            },
            "/api/v1/hosts/{host}": {
                "get": {
                    "summary": "Detailed host telemetry and alerts",
                    "responses": {
                        "200": {
                            "description": "HostDetail",
                            "content": { "application/json": { "schema": schema_for!(HostDetail) } }
                        }
                    }
                }
            },
            "/api/v1/hosts/{host}/history": {
                "get": {
                    "summary": "Downsampled metric history",
                    "responses": {
                        "200": {
                            "description": "MetricHistoryResponse",
                            "content": { "application/json": { "schema": schema_for!(MetricHistoryResponse) } }
                        }
                    }
                }
            },
            "/api/v1/health": {
                "get": {
                    "summary": "Monitor health",
                    "responses": {
                        "200": {
                            "description": "MonitorHealth",
                            "content": { "application/json": { "schema": schema_for!(MonitorHealth) } }
                        }
                    }
                }
            }
        }
    }))
}

async fn post_streamable_mcp(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    // MCP spec security requirement: validate Origin header to prevent DNS rebinding
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let host_ok = origin.starts_with("http://localhost")
            || origin.starts_with("http://127.0.0.1")
            || origin.starts_with("http://[::1]");
        if !host_ok {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": "invalid_origin" })),
            )
                .into_response();
        }
    }
    let mcp = McpServer::new(Arc::clone(&state.core));
    match mcp.handle_request(&body) {
        Some(resp) => (
            StatusCode::OK,
            [(
                header::HeaderName::from_static("mcp-protocol-version"),
                HeaderValue::from_static(MCP_PROTOCOL_VERSION),
            )],
            Json(resp),
        )
            .into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

// ---------- Embedded Web UI Static Fallback ----------

async fn serve_web_ui(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(file) = WebAssets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        return (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime.as_ref())
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            )],
            file.data,
        )
            .into_response();
    }

    // SPA fallback to index.html for client-side routes (never for /api/*)
    if !path.starts_with("api/")
        && let Some(index) = WebAssets::get("index.html")
    {
        return (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            )],
            index.data,
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "not_found" })),
    )
        .into_response()
}

// ---------- Uniform API Error Mapping ----------

struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: msg.into(),
        }
    }
    fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: msg.into(),
        }
    }
    fn forbidden(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message: msg.into(),
        }
    }
}

impl From<StorageError> for ApiError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::NotFound(m) => Self {
                status: StatusCode::NOT_FOUND,
                code: "not_found",
                message: m,
            },
            StorageError::Conflict(m) => Self {
                status: StatusCode::CONFLICT,
                code: "conflict",
                message: m,
            },
            StorageError::Validation(m) => Self::bad_request(m),
            other => Self {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "internal_error",
                message: other.to_string(),
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({
                "ok": false,
                "error": {
                    "code": self.code,
                    "message": self.message
                }
            })),
        )
            .into_response()
    }
}
