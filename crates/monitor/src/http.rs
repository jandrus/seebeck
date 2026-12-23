use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{ConnectInfo, FromRequest, FromRequestParts, Path as AxumPath, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router, middleware};
use rust_embed::RustEmbed;
use seebeck_protocol::{
    AccessSettings, AlarmPolicy, AlarmPolicyOverride, AlertList, AlertState, AuthStatus,
    BootstrapAdminRequest, ChangePasswordRequest, CreateSilenceRequest, CreateUserRequest,
    DiskList, EmailSettingsUpdate, EmailSettingsView, FleetSummary, GpuList, HostDetail, HostList,
    LoginRequest, MetricHistoryResponse, MonitorHealth, MonitorSettingsView, NodeConfigEntry,
    NodeConfigUpsert, ProbeNodeRequest, ProbeNodeResponse, SilenceList, SilenceRecord,
    TelegramSettingsUpdate, TelegramSettingsView, UpdateUserRequest, UserList, UserView,
    parse_name,
};
use serde::Deserialize;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tracing::error;

use crate::auth::{
    Actor, LoginThrottle, Permission, SESSION_COOKIE_NAME, SESSION_TTL_DAYS,
    extract_session_cookie, has_permission,
};
use crate::core::MonitorCore;
use crate::fleet::{DeviceChoice, ReadScope};
use crate::mcp::{MCP_KNOWN_VERSIONS, MCP_PROTOCOL_VERSION, McpServer};
use crate::openapi::openapi_document;
use crate::storage::StorageError;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct WebAssets;

#[derive(Clone)]
pub struct MonitorHttpState {
    pub core: Arc<MonitorCore>,
    pub throttle: Arc<LoginThrottle>,
    /// One long query at a time. They would only wait for each other in the database.
    slow: Arc<Semaphore>,
}

impl MonitorHttpState {
    pub fn new(core: Arc<MonitorCore>) -> Self {
        Self {
            core,
            throttle: Arc::default(),
            slow: Arc::new(Semaphore::new(1)),
        }
    }

    /// Runs a query that may take long away from the threads that poll and answer. A
    /// caller that gives up while waiting for its turn costs nothing.
    async fn slow<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ApiError> {
        let turn = Arc::clone(&self.slow).acquire_owned();
        let Ok(Ok(turn)) = tokio::time::timeout(SLOW_QUERY_WAIT, turn).await else {
            return Err(ApiError {
                retry_after: Some(SLOW_QUERY_WAIT.as_secs()),
                ..ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "busy",
                    "Too many history queries are waiting. Try again later",
                )
            });
        };
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        });
        done.await.map_err(|e| {
            error!("a query ended unexpectedly: {e}");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "The query ended unexpectedly",
            )
        })
    }
}

/// How long a slow query may wait for its turn.
const SLOW_QUERY_WAIT: Duration = Duration::from_secs(10);

/// Marks requests from the local Unix socket. The socket's file permissions decide who
/// may connect, so these callers do not sign in. They can only read.
#[derive(Clone, Copy)]
struct LocalPeer;

/// Read-only routes, served on the network and on the local socket.
fn read_routes() -> Router<MonitorHttpState> {
    Router::new()
        .route("/api/v1/health", get(get_health))
        .route("/api/v1/auth/status", get(get_auth_status))
        .route("/api/v1/summary", get(get_summary))
        .route("/api/v1/hosts", get(get_hosts))
        .route("/api/v1/hosts/{host}", get(get_host_detail))
        .route("/api/v1/hosts/{host}/history", get(get_host_history))
        .route("/api/v1/gpus", get(get_gpus))
        .route("/api/v1/disks", get(get_disks))
        .route("/api/v1/alerts", get(get_alerts))
        .route("/api/v1/silences", get(get_silences))
        .route("/api/v1/settings", get(get_settings))
        .route("/llms.txt", get(get_llms_txt))
        .route("/llms-full.txt", get(get_llms_full_txt))
        .route("/openapi.json", get(get_openapi_json))
}

/// The router for the network: web UI, API, sign-in and settings.
pub fn build_router(state: MonitorHttpState, enable_streamable_mcp: bool) -> Router {
    let mut router = read_routes()
        .route("/api/v1/auth/bootstrap", post(post_bootstrap_admin))
        .route("/api/v1/auth/login", post(post_login))
        .route("/api/v1/auth/logout", post(post_logout))
        .route("/api/v1/auth/password", post(post_password))
        .route("/api/v1/silences", post(post_silence))
        .route("/api/v1/silences/{id}", delete(delete_silence))
        .route("/api/v1/settings/access", put(put_access_settings))
        .route("/api/v1/settings/alarms", put(put_alarm_policy))
        .route(
            "/api/v1/settings/hosts/{host}/alarms",
            put(put_host_override).delete(delete_host_override),
        )
        .route("/api/v1/settings/telegram", put(put_telegram_settings))
        .route("/api/v1/settings/telegram/test", post(post_telegram_test))
        .route("/api/v1/settings/email", put(put_email_settings))
        .route("/api/v1/settings/email/test", post(post_email_test))
        .route("/api/v1/nodes", post(post_node))
        .route("/api/v1/nodes/probe", post(post_probe_node))
        .route("/api/v1/nodes/{id}", put(put_node).delete(delete_node))
        .route(
            "/api/v1/nodes/{id}/reset-baseline",
            post(post_reset_baseline),
        )
        .route("/api/v1/users", get(get_users).post(post_user))
        .route("/api/v1/users/{id}", put(put_user).delete(delete_user));
    if enable_streamable_mcp {
        router = router.route("/mcp", post(post_mcp));
    }
    router
        .fallback(serve_web_ui)
        .layer(middleware::map_response(add_security_headers))
        .with_state(state)
}

/// The router for the local socket: reads and MCP, nothing that changes anything.
pub fn build_local_router(core: Arc<MonitorCore>) -> Router {
    read_routes()
        .route("/mcp", post(post_mcp))
        .fallback(async || ApiError::not_found("no such endpoint on the local socket"))
        .layer(Extension(LocalPeer))
        .with_state(MonitorHttpState::new(core))
}

async fn add_security_headers(mut resp: Response) -> Response {
    let headers = resp.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; \
             form-action 'self'; frame-ancestors 'none'",
        ),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "same-origin"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    resp
}

// ---------- Who is calling ----------

/// A caller who may see the dashboard: signed in with that permission, anonymous where
/// that is allowed, or local.
struct Viewer(ReadScope);

impl FromRequestParts<MonitorHttpState> for Viewer {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &MonitorHttpState,
    ) -> Result<Self, ApiError> {
        if parts.extensions.get::<LocalPeer>().is_some() {
            return Ok(Self(ReadScope::LOCAL));
        }
        if let Some((user, _)) = session_of(&state.core, &parts.headers)? {
            if !has_permission(&user, Permission::ViewDashboard) {
                return Err(ApiError::forbidden(
                    "Your account may not view the dashboard",
                ));
            }
            return Ok(Self(ReadScope::of(Some(&user))));
        }
        if state
            .core
            .storage
            .get_access_settings()?
            .allow_anonymous_view
        {
            return Ok(Self(ReadScope::of(None)));
        }
        Err(ApiError::unauthorized("Sign in to view the dashboard"))
    }
}

/// A signed-in user and their session token.
struct SignedIn {
    user: UserView,
    session: String,
}

impl SignedIn {
    fn require(&self, permission: Permission) -> Result<(), ApiError> {
        if has_permission(&self.user, permission) {
            return Ok(());
        }
        let what = match permission {
            Permission::ViewDashboard => "view the dashboard",
            Permission::ManageSilences => "manage silences",
            Permission::ManageAlarms => "manage alarms",
            Permission::ManageTelegram => "manage Telegram and email",
            Permission::ManageNodes => "manage nodes",
            Permission::ManageUsers => "manage users",
        };
        Err(ApiError::forbidden(format!("Your account may not {what}")))
    }
}

impl FromRequestParts<MonitorHttpState> for SignedIn {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &MonitorHttpState,
    ) -> Result<Self, ApiError> {
        // Reject cross-site browser requests (CSRF defense)
        if parts
            .headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "cross-site")
        {
            return Err(ApiError::forbidden("Cross-site requests are rejected"));
        }
        let (user, session) = session_of(&state.core, &parts.headers)?
            .ok_or_else(|| ApiError::unauthorized("Sign in required"))?;
        Ok(Self { user, session })
    }
}

fn session_of(
    core: &MonitorCore,
    headers: &HeaderMap,
) -> Result<Option<(UserView, String)>, ApiError> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let Some(token) = extract_session_cookie(cookie) else {
        return Ok(None);
    };
    Ok(core.session_user(&token)?.map(|user| (user, token)))
}

/// Address used to slow down password guessing.
struct ClientAddr(IpAddr);

impl<S: Sync> FromRequestParts<S> for ClientAddr {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| {
                c.0.ip().to_canonical()
            });
        // One IPv6 host can use any address in its /64.
        Ok(Self(match ip {
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX))),
            v4 => v4,
        }))
    }
}

/// Like axum's `Json` and `Query`, but a rejected request gets the usual error body.
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
struct Body<T>(T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(ApiError))]
struct Query<T>(T);

// ---------- Auth Handlers ----------

fn session_cookie(token: &str) -> HeaderValue {
    let max_age = SESSION_TTL_DAYS * 86_400;
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}"
    ))
    .expect("tokens are hexadecimal")
}

async fn get_auth_status(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Json<AuthStatus>, ApiError> {
    let user = session_of(&state.core, &headers)?.map(|(user, _)| user);
    Ok(Json(AuthStatus {
        authenticated: user.is_some(),
        allow_anonymous_view: state
            .core
            .storage
            .get_access_settings()?
            .allow_anonymous_view,
        has_users: state.core.storage.user_count()? > 0,
        user,
    }))
}

async fn post_bootstrap_admin(
    State(state): State<MonitorHttpState>,
    ClientAddr(addr): ClientAddr,
    Body(req): Body<BootstrapAdminRequest>,
) -> Result<Response, ApiError> {
    begin_attempt(&state, addr, SETUP_CODE)?;
    let (user, token) = state.core.bootstrap_admin(&req).await?;
    state.throttle.succeeded(addr, SETUP_CODE);
    Ok((
        StatusCode::CREATED,
        [(header::SET_COOKIE, session_cookie(&token))],
        Json(user),
    )
        .into_response())
}

async fn post_login(
    State(state): State<MonitorHttpState>,
    ClientAddr(addr): ClientAddr,
    Body(req): Body<LoginRequest>,
) -> Result<Response, ApiError> {
    begin_attempt(&state, addr, &req.username)?;
    let Some((user, token)) = state.core.login(&req.username, &req.password).await? else {
        return Err(ApiError::unauthorized("Invalid username or password"));
    };
    state.throttle.succeeded(addr, &req.username);
    Ok(([(header::SET_COOKIE, session_cookie(&token))], Json(user)).into_response())
}

async fn post_password(
    State(state): State<MonitorHttpState>,
    ClientAddr(addr): ClientAddr,
    caller: SignedIn,
    Body(req): Body<ChangePasswordRequest>,
) -> Result<StatusCode, ApiError> {
    begin_attempt(&state, addr, &caller.user.username)?;
    let changed = state
        .core
        .change_own_password(&caller.user, &req, &caller.session)
        .await?;
    if !changed {
        return Err(ApiError::forbidden("The current password is wrong"));
    }
    state.throttle.succeeded(addr, &caller.user.username);
    Ok(StatusCode::NO_CONTENT)
}

/// Stands for the account in attempts to guess the setup code. Not a possible name.
const SETUP_CODE: &str = "";

fn begin_attempt(state: &MonitorHttpState, addr: IpAddr, account: &str) -> Result<(), ApiError> {
    state
        .throttle
        .begin(addr, account, state.core.clock.instant())
        .map_err(|wait| {
            let secs = wait.as_secs() + 1;
            ApiError {
                retry_after: Some(secs),
                ..ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too_many_attempts",
                    format!("Too many failed attempts. Try again in {secs}s"),
                )
            }
        })
}

async fn post_logout(
    State(state): State<MonitorHttpState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some((_, token)) = session_of(&state.core, &headers)? {
        state.core.logout(&token)?;
    }
    let expired = format!("{SESSION_COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
    Ok((
        [(header::SET_COOKIE, expired)],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response())
}

// ---------- Read Telemetry Handlers ----------

/// Answers 503 when the monitor is not monitoring, so that load balancers and uptime
/// checks notice without reading the body.
async fn get_health(State(state): State<MonitorHttpState>) -> (StatusCode, Json<MonitorHealth>) {
    let health = state.core.health();
    let status = match health.status.as_str() {
        "failing" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::OK,
    };
    (status, Json(health))
}

async fn get_summary(
    State(state): State<MonitorHttpState>,
    Viewer(scope): Viewer,
) -> Result<Json<FleetSummary>, ApiError> {
    Ok(Json(state.core.fleet_summary(scope)?))
}

async fn get_hosts(
    State(state): State<MonitorHttpState>,
    Viewer(scope): Viewer,
) -> Result<Json<HostList>, ApiError> {
    let hosts = state.core.fleet_summary(scope)?.hosts;
    Ok(Json(HostList { hosts }))
}

async fn get_host_detail(
    State(state): State<MonitorHttpState>,
    Viewer(scope): Viewer,
    AxumPath(host): AxumPath<String>,
) -> Result<Json<HostDetail>, ApiError> {
    Ok(Json(state.core.inspect_host(&host, scope)?))
}

#[derive(Deserialize)]
struct HistoryQuery {
    metric: String,
    gpu_index: Option<u32>,
    gpu_id: Option<String>,
    disk: Option<String>,
    window: Option<String>,
    points: Option<usize>,
}

async fn get_host_history(
    State(state): State<MonitorHttpState>,
    _: Viewer,
    AxumPath(host): AxumPath<String>,
    Query(q): Query<HistoryQuery>,
) -> Result<Json<MetricHistoryResponse>, ApiError> {
    let core = Arc::clone(&state.core);
    let work = move || {
        core.query_history(
            &host,
            &q.metric,
            DeviceChoice {
                gpu_index: q.gpu_index,
                gpu_id: q.gpu_id.as_deref(),
                disk: q.disk.as_deref(),
            },
            q.window.as_deref().unwrap_or("1h"),
            q.points.unwrap_or(120),
        )
    };
    Ok(Json(state.slow(work).await??))
}

#[derive(Deserialize)]
struct GpuQuery {
    host: Option<String>,
    vendor: Option<String>,
}

async fn get_gpus(
    State(state): State<MonitorHttpState>,
    _: Viewer,
    Query(q): Query<GpuQuery>,
) -> Result<Json<GpuList>, ApiError> {
    let vendor = q.vendor.as_deref().map(parse_name).transpose();
    let vendor = vendor.map_err(ApiError::bad_request)?;
    let gpus = state.core.list_gpus(q.host.as_deref(), vendor)?;
    Ok(Json(GpuList { gpus }))
}

#[derive(Deserialize)]
struct DiskQuery {
    host: Option<String>,
}

async fn get_disks(
    State(state): State<MonitorHttpState>,
    _: Viewer,
    Query(q): Query<DiskQuery>,
) -> Result<Json<DiskList>, ApiError> {
    Ok(Json(state.core.list_disks(q.host.as_deref())?))
}

#[derive(Deserialize)]
struct AlertsQuery {
    state: Option<String>,
    host: Option<String>,
    limit: Option<usize>,
}

/// Parses `firing`, `resolved` or `all`.
pub fn parse_alert_state(name: &str) -> Result<Option<AlertState>, String> {
    match name {
        "all" => Ok(None),
        other => parse_name(other)
            .map(Some)
            .map_err(|_| format!("unknown state '{other}'; use firing, resolved or all")),
    }
}

async fn get_alerts(
    State(state): State<MonitorHttpState>,
    _: Viewer,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<AlertList>, ApiError> {
    let filter =
        parse_alert_state(q.state.as_deref().unwrap_or("all")).map_err(ApiError::bad_request)?;
    let alerts = state
        .core
        .list_alerts(filter, q.host.as_deref(), q.limit.unwrap_or(100))?;
    Ok(Json(AlertList { alerts }))
}

async fn get_silences(
    State(state): State<MonitorHttpState>,
    Viewer(scope): Viewer,
) -> Result<Json<SilenceList>, ApiError> {
    let mut silences = state.core.list_silences()?;
    if !scope.account_names {
        silences.iter_mut().for_each(|s| s.created_by.clear());
    }
    Ok(Json(SilenceList { silences }))
}

async fn post_silence(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<CreateSilenceRequest>,
) -> Result<(StatusCode, Json<SilenceRecord>), ApiError> {
    caller.require(Permission::ManageSilences)?;
    let record = state.core.create_silence(&req, &caller.user.username)?;
    Ok((StatusCode::CREATED, Json(record)))
}

async fn delete_silence(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    caller.require(Permission::ManageSilences)?;
    state.core.delete_silence(id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Settings & Node Config Handlers ----------

/// Returns only the sections the caller may manage.
async fn get_settings(
    State(state): State<MonitorHttpState>,
    local: Option<Extension<LocalPeer>>,
    caller: Result<SignedIn, ApiError>,
) -> Result<Json<MonitorSettingsView>, ApiError> {
    let view = if local.is_some() {
        state.core.settings_view(|_| true)?
    } else {
        let user = caller?.user;
        state.core.settings_view(|p| has_permission(&user, p))?
    };
    Ok(Json(view))
}

async fn put_access_settings(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<AccessSettings>,
) -> Result<Json<AccessSettings>, ApiError> {
    caller.require(Permission::ManageUsers)?;
    Ok(Json(state.core.update_access_settings(&req)?))
}

async fn put_alarm_policy(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<AlarmPolicy>,
) -> Result<Json<AlarmPolicy>, ApiError> {
    caller.require(Permission::ManageAlarms)?;
    Ok(Json(state.core.update_alarm_policy(&req)?))
}

async fn put_host_override(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(host): AxumPath<String>,
    Body(req): Body<AlarmPolicyOverride>,
) -> Result<StatusCode, ApiError> {
    caller.require(Permission::ManageAlarms)?;
    state.core.update_host_alarm_override(&host, &req)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_host_override(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(host): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    caller.require(Permission::ManageAlarms)?;
    state.core.clear_host_alarm_override(&host)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn put_telegram_settings(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<TelegramSettingsUpdate>,
) -> Result<Json<TelegramSettingsView>, ApiError> {
    caller.require(Permission::ManageTelegram)?;
    Ok(Json(state.core.update_telegram(&req)?))
}

async fn post_telegram_test(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
) -> Result<Json<serde_json::Value>, ApiError> {
    caller.require(Permission::ManageTelegram)?;
    let message = state
        .core
        .test_telegram()
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(serde_json::json!({ "ok": true, "message": message })))
}

async fn put_email_settings(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<EmailSettingsUpdate>,
) -> Result<Json<EmailSettingsView>, ApiError> {
    caller.require(Permission::ManageTelegram)?;
    Ok(Json(state.core.update_email(&req)?))
}

async fn post_email_test(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
) -> Result<Json<serde_json::Value>, ApiError> {
    caller.require(Permission::ManageTelegram)?;
    let message = state
        .core
        .test_email()
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(serde_json::json!({ "ok": true, "message": message })))
}

async fn post_node(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<NodeConfigUpsert>,
) -> Result<(StatusCode, Json<NodeConfigEntry>), ApiError> {
    caller.require(Permission::ManageNodes)?;
    Ok((StatusCode::CREATED, Json(state.core.create_node(&req)?)))
}

async fn put_node(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(id): AxumPath<i64>,
    Body(req): Body<NodeConfigUpsert>,
) -> Result<Json<NodeConfigEntry>, ApiError> {
    caller.require(Permission::ManageNodes)?;
    Ok(Json(state.core.update_node(id, &req)?))
}

async fn delete_node(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    caller.require(Permission::ManageNodes)?;
    state.core.delete_node(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_reset_baseline(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    caller.require(Permission::ManageNodes)?;
    state.core.reset_node_baseline(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn post_probe_node(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<ProbeNodeRequest>,
) -> Result<Json<ProbeNodeResponse>, ApiError> {
    caller.require(Permission::ManageNodes)?;
    let (snapshot, latency_ms) = state
        .core
        .probe_node_url(&req.url)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(ProbeNodeResponse {
        latency_ms,
        snapshot,
    }))
}

// ---------- Users & Permissions Handlers ----------

async fn get_users(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
) -> Result<Json<UserList>, ApiError> {
    caller.require(Permission::ManageUsers)?;
    let users = state.core.storage.list_users()?;
    Ok(Json(UserList { users }))
}

async fn post_user(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    Body(req): Body<CreateUserRequest>,
) -> Result<(StatusCode, Json<UserView>), ApiError> {
    caller.require(Permission::ManageUsers)?;
    let user = state
        .core
        .create_user(Actor::User(&caller.user), &req)
        .await?;
    Ok((StatusCode::CREATED, Json(user)))
}

async fn put_user(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(id): AxumPath<i64>,
    Body(req): Body<UpdateUserRequest>,
) -> Result<Json<UserView>, ApiError> {
    caller.require(Permission::ManageUsers)?;
    let keep_session = (id == caller.user.id).then(|| caller.session.clone());
    let user = state
        .core
        .update_user(Actor::User(&caller.user), id, &req, keep_session)
        .await?;
    Ok(Json(user))
}

async fn delete_user(
    State(state): State<MonitorHttpState>,
    caller: SignedIn,
    AxumPath(id): AxumPath<i64>,
) -> Result<StatusCode, ApiError> {
    caller.require(Permission::ManageUsers)?;
    state.core.delete_user(Actor::User(&caller.user), id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Agent Self-Discovery & MCP ----------

const MARKDOWN: [(HeaderName, &str); 1] = [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")];

async fn get_llms_txt() -> impl IntoResponse {
    let body = "# Seebeck\n\n\
> Agent-first, zero-Docker Linux hardware fleet monitor aggregating strictly read-only HTTP GET `seebeck-node` agents across Intel/AMD CPUs and NVIDIA/AMD/mixed GPUs.\n\n\
## Read-Only Agent Endpoints\n\n\
- [Fleet Summary](/api/v1/summary): Anomaly-first overview of all hosts, GPUs, and active alerts.\n\
- [Host List](/api/v1/hosts): Per-host rollup metrics and status.\n\
- [GPU Inventory](/api/v1/gpus): Fleet-wide NVIDIA & AMD GPU telemetry.\n\
- [Disks](/api/v1/disks): Local file systems and NVMe drives of every host. Network drives are left out.\n\
- [Alerts](/api/v1/alerts?state=firing): Firing and historical thermal, utilization, disk, offline, and sensor-error alerts.\n\
- [Health](/api/v1/health): State of the monitor itself. Answers 503 when it is not monitoring.\n\
- [OpenAPI 3.1 Spec](/openapi.json): Machine-readable API schema.\n\
- [Full Agent Guide](/llms-full.txt): Extended markdown API and CLI usage guide.\n";
    (MARKDOWN, body)
}

async fn get_llms_full_txt() -> impl IntoResponse {
    (MARKDOWN, include_str!("../../../skills/seebeck/SKILL.md"))
}

async fn get_openapi_json() -> Json<serde_json::Value> {
    Json(openapi_document())
}

/// A browser sends `Origin`. Only pages on this machine may use MCP, which stops DNS
/// rebinding (required by the MCP specification).
fn is_loopback_origin(origin: &HeaderValue) -> bool {
    let Some(url) = origin
        .to_str()
        .ok()
        .and_then(|o| reqwest::Url::parse(o).ok())
    else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

async fn post_mcp(
    State(state): State<MonitorHttpState>,
    Viewer(scope): Viewer,
    headers: HeaderMap,
    Body(body): Body<serde_json::Value>,
) -> Result<Response, ApiError> {
    if headers
        .get(header::ORIGIN)
        .is_some_and(|o| !is_loopback_origin(o))
    {
        return Err(ApiError::forbidden(
            "MCP requests from this web origin are not allowed",
        ));
    }
    const VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");
    if let Some(asked) = headers.get(VERSION)
        && !MCP_KNOWN_VERSIONS.iter().any(|v| asked == v)
    {
        return Err(ApiError::bad_request(format!(
            "unsupported MCP-Protocol-Version; this server knows {}",
            MCP_KNOWN_VERSIONS.join(", ")
        )));
    }
    let version = (VERSION, HeaderValue::from_static(MCP_PROTOCOL_VERSION));
    let server = McpServer::new(Arc::clone(&state.core), scope);
    let answer = state.slow(move || server.handle(&body)).await?;
    Ok(match answer {
        Some(answer) => ([version], Json(answer)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    })
}

// ---------- Embedded Web UI Static Fallback ----------

async fn serve_web_ui(method: Method, uri: Uri) -> Response {
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        p => p,
    };
    if !matches!(method, Method::GET | Method::HEAD) || path.starts_with("api/") {
        return ApiError::not_found("no such endpoint").into_response();
    }
    if let Some(file) = WebAssets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        return ([(header::CONTENT_TYPE, mime.to_string())], file.data).into_response();
    }
    // Client-side routes are handled by the page itself.
    match WebAssets::get("index.html") {
        Some(index) => (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            index.data,
        )
            .into_response(),
        None => ApiError::not_found("the web UI is not part of this build").into_response(),
    }
}

// ---------- Uniform API Error Mapping ----------

struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after: None,
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}

impl From<StorageError> for ApiError {
    fn from(e: StorageError) -> Self {
        match e {
            StorageError::NotFound(_) => Self::not_found(e.to_string()),
            StorageError::Conflict(m) => Self::new(StatusCode::CONFLICT, "conflict", m),
            StorageError::Validation(m) => Self::bad_request(m),
            StorageError::Forbidden(m) => Self::forbidden(m),
            StorageError::Sqlite(_) | StorageError::Serde(_) | StorageError::Io(_) => {
                error!("request failed: {e}");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    e.to_string(),
                )
            }
        }
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        Self::new(e.status(), "bad_request", e.body_text())
    }
}

impl From<QueryRejection> for ApiError {
    fn from(e: QueryRejection) -> Self {
        Self::new(e.status(), "bad_request", e.body_text())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(serde_json::json!({
            "ok": false,
            "error": { "code": self.code, "message": self.message }
        }));
        let mut resp = (self.status, body).into_response();
        if let Some(secs) = self.retry_after {
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        resp
    }
}
