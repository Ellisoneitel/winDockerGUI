use super::{
    auth::{self, AuthService, RawSession, SESSION_COOKIE},
    db::{
        AccessGrant, AuditEvent, ControlDb, InstancePolicy, JobRecord, Principal, PrincipalRole,
        RestoreRecord, SnapshotRecord,
    },
    guacamole::GuacamoleBroker,
    jobs::{JobActor, JobManager},
    network::{self, NetworkGuardStatus},
    vault::SecretVault,
};
use crate::{
    docker, engine,
    models::{
        CreateInstanceRequest, InstanceSummary, NetworkMode, PayloadKind, RuntimeState,
        SnapshotMetadata, SnapshotOwner, TransferMode, UpdateInstanceRequest,
    },
    snapshots, storage,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
    Json, Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env,
    net::SocketAddr,
    path::{Component, Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{fs as async_fs, io::AsyncWriteExt};
use tower_http::{
    catch_panic::CatchPanicLayer,
    services::{ServeDir, ServeFile},
    trace::TraceLayer,
};
use tracing::{info, warn};
use uuid::Uuid;
use zeroize::Zeroize;

#[derive(Clone)]
struct ServerState {
    db: ControlDb,
    auth: AuthService,
    vault: SecretVault,
    jobs: JobManager,
    guacamole: GuacamoleBroker,
    instances_root: PathBuf,
    inbox_root: PathBuf,
    public_base: String,
    require_network_guard: bool,
    upload_limit_bytes: u64,
    login_throttle: LoginThrottle,
}

#[derive(Clone, Default)]
struct LoginThrottle(Arc<Mutex<HashMap<String, LoginAttempt>>>);

#[derive(Clone)]
struct LoginAttempt {
    failures: u32,
    window_started: Instant,
    blocked_until: Option<Instant>,
}

#[derive(Debug)]
struct Config {
    listen: SocketAddr,
    data_root: PathBuf,
    instances_root: PathBuf,
    web_root: PathBuf,
    public_base: String,
    secure_cookie: bool,
    require_network_guard: bool,
    upload_limit_bytes: u64,
    master_key: String,
    guacamole_secret: String,
    guacamole_internal: String,
    guacamole_public: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorDetail {
    code: &'static str,
    message: String,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "bad_request",
            message: message.into(),
        }
    }
    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
        }
    }
    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message: message.into(),
        }
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
        }
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
        }
    }
    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: ErrorDetail {
                    code: self.code,
                    message: self.message,
                },
            }),
        )
            .into_response()
    }
}

impl From<String> for ApiError {
    fn from(value: String) -> Self {
        ApiError::bad_request(value)
    }
}

pub async fn run() -> Result<(), String> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "windocker_gui_lib=info,tower_http=info".into()),
        )
        .init();
    let config = Config::from_env()?;
    storage::ensure_root(&config.instances_root).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(config.data_root.join("inbox")).map_err(|error| error.to_string())?;
    let db = ControlDb::open(&config.data_root)?;
    let auth = AuthService::new(db.clone(), config.secure_cookie);
    bootstrap_admin(&auth, &db)?;
    let vault = SecretVault::from_base64(db.clone(), &config.master_key)?;
    let guacamole = GuacamoleBroker::new(
        config.guacamole_internal.clone(),
        config.guacamole_public.clone(),
        &config.guacamole_secret,
    )?;
    let jobs = JobManager::new(
        db.clone(),
        config.instances_root.clone(),
        vault.clone(),
        config.require_network_guard,
    );
    let state = ServerState {
        db,
        auth,
        vault,
        jobs,
        guacamole,
        instances_root: config.instances_root.clone(),
        inbox_root: config.data_root.join("inbox"),
        public_base: config.public_base.clone(),
        require_network_guard: config.require_network_guard,
        upload_limit_bytes: config.upload_limit_bytes,
        login_throttle: LoginThrottle::default(),
    };
    reconcile(&state)?;
    tokio::spawn(auto_stop_monitor(state.clone()));
    tokio::spawn(network_guard_monitor(state.clone()));

    let api = api_router(state.clone());
    let index = config.web_root.join("index.html");
    let static_files = ServeDir::new(&config.web_root).fallback(ServeFile::new(index));
    let app = Router::new()
        .nest("/api/v1", api)
        .fallback_service(static_files)
        .layer(middleware::from_fn(security_headers))
        .layer(CatchPanicLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|error| format!("could not listen on {}: {error}", config.listen))?;
    info!(address = %config.listen, database = %config.data_root.join("control.sqlite3").display(), "WinDocker control plane ready");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .map_err(|error| error.to_string())
}

fn api_router(state: ServerState) -> Router<ServerState> {
    let media = post(upload_media).layer(DefaultBodyLimit::disable());
    Router::new()
        .route("/healthz", get(health))
        .route("/setup", get(setup_status))
        .route("/auth/admin/login", post(admin_login))
        .route("/auth/fellow/login", post(fellow_login))
        .route("/auth/session", get(session))
        .route("/auth/logout", post(logout))
        .route(
            "/admin/instances",
            get(admin_instances).post(admin_create_instance),
        )
        .route(
            "/admin/instances/:id",
            get(admin_instance)
                .patch(admin_update_instance)
                .delete(admin_delete_instance),
        )
        .route(
            "/admin/instances/:id/lifecycle/:action",
            post(admin_lifecycle),
        )
        .route(
            "/admin/instances/:id/policy",
            get(admin_policy).put(admin_update_policy),
        )
        .route(
            "/admin/instances/:id/access",
            get(admin_access)
                .post(admin_rotate_access)
                .delete(admin_revoke_access),
        )
        .route(
            "/admin/instances/:id/snapshots",
            get(admin_snapshots).post(admin_create_snapshot),
        )
        .route(
            "/admin/instances/:id/snapshots/:snapshot_id",
            patch(admin_update_snapshot).delete(admin_delete_snapshot),
        )
        .route(
            "/admin/instances/:id/snapshots/:snapshot_id/restore",
            post(admin_restore_snapshot),
        )
        .route(
            "/admin/instances/:id/undo-restore",
            post(admin_undo_restore),
        )
        .route("/admin/instances/:id/desktop", post(admin_desktop))
        .route("/admin/media", media)
        .route("/admin/audit", get(admin_audit))
        .route("/fellow/workspace", get(fellow_workspace))
        .route("/fellow/lifecycle/:action", post(fellow_lifecycle))
        .route("/fellow/snapshots", post(fellow_create_snapshot))
        .route(
            "/fellow/snapshots/:snapshot_id",
            patch(fellow_rename_snapshot).delete(fellow_delete_snapshot),
        )
        .route(
            "/fellow/snapshots/:snapshot_id/restore",
            post(fellow_restore_snapshot),
        )
        .route("/fellow/undo-restore", post(fellow_undo_restore))
        .route("/fellow/desktop", post(fellow_desktop))
        .route("/jobs/:id", get(get_job))
        .route("/jobs-active", get(get_active_job))
        .route("/jobs/:id/cancel", post(cancel_job))
        .route("/jobs/:id/restart-after", put(update_job_restart))
        .with_state(state)
}

impl Config {
    fn from_env() -> Result<Self, String> {
        let data_root = PathBuf::from(
            env::var("WINDOCKER_DATA_ROOT").unwrap_or_else(|_| "/var/lib/windocker".into()),
        );
        let listen = env::var("WINDOCKER_LISTEN")
            .unwrap_or_else(|_| "0.0.0.0:3000".into())
            .parse()
            .map_err(|_| "WINDOCKER_LISTEN must be an IP address and port".to_string())?;
        let public_base = env::var("WINDOCKER_PUBLIC_BASE")
            .unwrap_or_else(|_| "https://windocker.local".into())
            .trim_end_matches('/')
            .to_string();
        if !public_base.starts_with("https://") && !env_bool("WINDOCKER_ALLOW_INSECURE_HTTP", false)
        {
            return Err("WINDOCKER_PUBLIC_BASE must use https:// (set WINDOCKER_ALLOW_INSECURE_HTTP only for local development)".into());
        }
        let master_key = env::var("WINDOCKER_MASTER_KEY").map_err(|_| {
            "WINDOCKER_MASTER_KEY is required; generate 32 random bytes and base64-encode them"
                .to_string()
        })?;
        let guacamole_secret = env::var("GUACAMOLE_JSON_SECRET").map_err(|_| {
            "GUACAMOLE_JSON_SECRET is required; generate 16 random bytes and hex-encode them"
                .to_string()
        })?;
        Ok(Self {
            listen,
            instances_root: PathBuf::from(
                env::var("WINDOCKER_INSTANCES_ROOT")
                    .unwrap_or_else(|_| data_root.join("instances").to_string_lossy().into_owned()),
            ),
            web_root: PathBuf::from(
                env::var("WINDOCKER_WEB_ROOT").unwrap_or_else(|_| "/opt/windocker/web".into()),
            ),
            guacamole_internal: env::var("GUACAMOLE_INTERNAL_URL")
                .unwrap_or_else(|_| "http://guacamole:8080/guacamole".into()),
            guacamole_public: env::var("GUACAMOLE_PUBLIC_URL")
                .unwrap_or_else(|_| format!("{public_base}/guacamole")),
            secure_cookie: env_bool("WINDOCKER_SECURE_COOKIE", true),
            require_network_guard: env_bool("WINDOCKER_REQUIRE_NETWORK_GUARD", true),
            upload_limit_bytes: env::var("WINDOCKER_UPLOAD_LIMIT_BYTES")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(20 * 1024 * 1024 * 1024),
            public_base,
            data_root,
            master_key,
            guacamole_secret,
        })
    }
}

fn bootstrap_admin(auth: &AuthService, db: &ControlDb) -> Result<(), String> {
    let username = env::var("WINDOCKER_BOOTSTRAP_USERNAME").ok();
    let password = env::var("WINDOCKER_BOOTSTRAP_PASSWORD").ok();
    match (username, password) {
        (Some(username), Some(password)) => {
            if auth.bootstrap_admin(&username, &password)? {
                info!(username, "created bootstrap administrator");
            }
            Ok(())
        }
        (None, None) => {
            if db.has_admin()? {
                Ok(())
            } else {
                Err("no administrator exists; set WINDOCKER_BOOTSTRAP_USERNAME and WINDOCKER_BOOTSTRAP_PASSWORD for the first start".into())
            }
        }
        _ => Err("set both WINDOCKER_BOOTSTRAP_USERNAME and WINDOCKER_BOOTSTRAP_PASSWORD, or neither after bootstrap".into()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FellowLoginRequest {
    public_id: String,
    username: String,
    password: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionResponse {
    role: PrincipalRole,
    instance_id: Option<String>,
    csrf_token: String,
    expires_at: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupResponse {
    initialized: bool,
    private_preview: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthResponse {
    status: &'static str,
    database: bool,
    docker: bool,
    kvm: bool,
    network_guard: NetworkGuardStatus,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminInstance {
    instance: InstanceSummary,
    policy: InstancePolicy,
    auto_stop: AutoStopStatus,
    access: Option<AccessGrant>,
    undo: Option<RestoreRecord>,
    active_job: Option<JobRecord>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoStopStatus {
    configured_minutes: Option<u32>,
    deadline: Option<String>,
    remaining_seconds: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdminCreateRequest {
    name: String,
    #[serde(default)]
    description: String,
    iso_upload_id: String,
    payload_upload_id: Option<String>,
    disk_gb: u16,
    ram_gb: u16,
    cpu_cores: u16,
    windows_username: String,
    windows_password: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicyUpdate {
    fellow_snapshot_quota: u32,
    max_snapshot_bytes: Option<u64>,
    fellow_can_start: bool,
    fellow_can_stop: bool,
    fellow_can_restart: bool,
    fellow_can_snapshot: bool,
    auto_stop_minutes: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessRequest {
    username: Option<String>,
    expires_at: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccessSecretResponse {
    grant: AccessGrant,
    password: String,
    workspace_url: String,
    shown_once: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotCreateBody {
    name: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    restart_after: bool,
    protected: Option<bool>,
    fellow_visible: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotUpdateBody {
    name: Option<String>,
    note: Option<String>,
    protected: Option<bool>,
    fellow_visible: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestartAfterBody {
    restart_after: bool,
}

#[derive(Debug, Deserialize)]
struct DesktopQuery {
    protocol: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    instance_id: Option<String>,
    limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadManifest {
    kind: String,
    paths: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadResponse {
    id: String,
    kind: String,
    bytes: u64,
    file_count: u64,
    display_name: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FellowSnapshot {
    #[serde(flatten)]
    snapshot: SnapshotMetadata,
    owner_kind: String,
    protected: bool,
    fellow_visible: bool,
    can_edit: bool,
    can_delete: bool,
    reference: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FellowWorkspace {
    instance: InstanceSummary,
    policy: InstancePolicy,
    auto_stop: AutoStopStatus,
    snapshots: Vec<FellowSnapshot>,
    undo: Option<RestoreRecord>,
    desktop_available: bool,
    active_job: Option<JobRecord>,
}

async fn health(State(state): State<ServerState>) -> Json<HealthResponse> {
    let host = docker::host_info(&state.instances_root);
    let guard = network::status(state.require_network_guard);
    Json(HealthResponse {
        status: if host.docker_accessible && host.kvm_available && guard.healthy {
            "ready"
        } else {
            "degraded"
        },
        database: state.db.connect().is_ok(),
        docker: host.docker_accessible,
        kvm: host.kvm_available,
        network_guard: guard,
    })
}

async fn setup_status(State(state): State<ServerState>) -> ApiResult<Json<SetupResponse>> {
    Ok(Json(SetupResponse {
        initialized: state.db.has_admin().map_err(ApiError::internal)?,
        private_preview: true,
    }))
}

async fn admin_login(
    State(state): State<ServerState>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Json(request): Json<LoginRequest>,
) -> ApiResult<Response> {
    let ip_key = format!("all:{}", address.ip());
    let key = format!(
        "admin:{}:{}",
        address.ip(),
        request.username.to_ascii_lowercase()
    );
    state.login_throttle.check(&ip_key)?;
    state.login_throttle.check(&key)?;
    match state.auth.login_admin(&request.username, &request.password) {
        Ok(session) => {
            state.login_throttle.success(&ip_key);
            state.login_throttle.success(&key);
            let _ = state.db.audit(
                "admin",
                &session.principal.principal_id,
                None,
                "auth.login",
                "success",
                "administrator signed in",
                Some(&address.ip().to_string()),
            );
            Ok(session_response(&state.auth, session))
        }
        Err(_) => {
            state.login_throttle.failure(&ip_key);
            state.login_throttle.failure(&key);
            let _ = state.db.audit(
                "anonymous",
                "unknown",
                None,
                "auth.login",
                "denied",
                "administrator login failed",
                Some(&address.ip().to_string()),
            );
            Err(ApiError::unauthorized("invalid username or password"))
        }
    }
}

async fn fellow_login(
    State(state): State<ServerState>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Json(request): Json<FellowLoginRequest>,
) -> ApiResult<Response> {
    let ip_key = format!("all:{}", address.ip());
    let key = format!("fellow:{}:{}", address.ip(), request.public_id);
    state.login_throttle.check(&ip_key)?;
    state.login_throttle.check(&key)?;
    match state
        .auth
        .login_fellow(&request.public_id, &request.username, &request.password)
    {
        Ok(session) => {
            state.login_throttle.success(&ip_key);
            state.login_throttle.success(&key);
            let _ = state.db.audit(
                "fellow",
                &session.principal.principal_id,
                session.principal.instance_id.as_deref(),
                "auth.login",
                "success",
                "workspace user signed in",
                Some(&address.ip().to_string()),
            );
            Ok(session_response(&state.auth, session))
        }
        Err(_) => {
            state.login_throttle.failure(&ip_key);
            state.login_throttle.failure(&key);
            let _ = state.db.audit(
                "anonymous",
                "unknown",
                None,
                "auth.login",
                "denied",
                "workspace login failed",
                Some(&address.ip().to_string()),
            );
            Err(ApiError::unauthorized("invalid workspace credentials"))
        }
    }
}

async fn session(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<SessionResponse>> {
    let principal = require_principal(&state, &headers, None, false)?;
    let csrf = cookie_value(&headers, "windocker_csrf")
        .filter(|token| AuthService::verify_csrf(&principal, token))
        .ok_or_else(|| ApiError::unauthorized("session verification cookie is missing"))?;
    Ok(Json(SessionResponse {
        role: principal.role,
        instance_id: principal.instance_id,
        csrf_token: csrf,
        expires_at: principal.expires_at,
    }))
}

async fn logout(State(state): State<ServerState>, headers: HeaderMap) -> ApiResult<Response> {
    let principal = require_principal(&state, &headers, None, true)?;
    state
        .auth
        .logout(&principal.session_id)
        .map_err(ApiError::internal)?;
    let secure = if state.auth.secure_cookie() {
        "; Secure"
    } else {
        ""
    };
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{secure}"
        ))
        .unwrap(),
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "windocker_csrf=; Path=/; SameSite=Strict; Max-Age=0{secure}"
        ))
        .unwrap(),
    );
    Ok(response)
}

fn session_response(auth_service: &AuthService, session: RawSession) -> Response {
    let max_age = (session.principal.expires_at - Utc::now().timestamp()).max(0);
    let secure = if auth_service.secure_cookie() {
        "; Secure"
    } else {
        ""
    };
    let csrf = session.csrf;
    let body = SessionResponse {
        role: session.principal.role,
        instance_id: session.principal.instance_id,
        csrf_token: csrf.clone(),
        expires_at: session.principal.expires_at,
    };
    let mut response = Json(body).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}",
            session.token
        ))
        .unwrap(),
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "windocker_csrf={csrf}; Path=/; SameSite=Strict; Max-Age={max_age}{secure}"
        ))
        .unwrap(),
    );
    response
}

async fn admin_instances(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<AdminInstance>>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    let mut response = Vec::new();
    for instance in engine::list_instances(&state.instances_root).map_err(app_error)? {
        response.push(admin_instance_envelope(&state, &principal, instance)?);
    }
    Ok(Json(response))
}

async fn admin_instance(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<AdminInstance>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    let instance = engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    Ok(Json(admin_instance_envelope(&state, &principal, instance)?))
}

fn admin_instance_envelope(
    state: &ServerState,
    principal: &Principal,
    instance: InstanceSummary,
) -> ApiResult<AdminInstance> {
    let policy = state
        .db
        .ensure_policy(&instance.config.id)
        .map_err(ApiError::internal)?;
    let auto_stop = auto_stop_status(&instance, &policy);
    Ok(AdminInstance {
        policy,
        auto_stop,
        access: state
            .db
            .access_grant_for_instance(&instance.config.id)
            .map_err(ApiError::internal)?,
        undo: state
            .db
            .latest_undo(
                &instance.config.id,
                principal.role.as_str(),
                &principal.principal_id,
            )
            .map_err(ApiError::internal)?,
        active_job: state
            .db
            .active_job_for_instance(&instance.config.id, "admin", &principal.principal_id)
            .map_err(ApiError::internal)?,
        instance,
    })
}

async fn admin_create_instance(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<AdminCreateRequest>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let (iso_kind, iso_path) = state
        .db
        .upload(&body.iso_upload_id, &principal.principal_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| {
            ApiError::bad_request(
                "ISO upload is missing, already used, or belongs to another administrator",
            )
        })?;
    if iso_kind != "iso" {
        return Err(ApiError::bad_request(
            "the selected upload is not a Windows ISO",
        ));
    }
    let payload = match body.payload_upload_id.as_deref() {
        Some(id) => Some((id.to_string(), state.db.upload(id, &principal.principal_id).map_err(ApiError::internal)?.ok_or_else(|| ApiError::bad_request("payload upload is missing, already used, or belongs to another administrator"))?)),
        None => None,
    };
    let (payload_kind, payload_path) = match payload
        .as_ref()
        .map(|(_, (kind, path))| (kind.as_str(), path.clone()))
    {
        Some(("payload-file", path)) => (PayloadKind::File, Some(path)),
        Some(("payload-folder", path)) => (PayloadKind::Folder, Some(path)),
        Some(_) => {
            return Err(ApiError::bad_request(
                "the selected upload is not a payload",
            ))
        }
        None => (PayloadKind::None, None),
    };
    let request = CreateInstanceRequest {
        name: body.name,
        description: body.description,
        iso_path: iso_path.to_string_lossy().into_owned(),
        iso_transfer: TransferMode::Move,
        payload_kind,
        payload_path: payload_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        payload_transfer: TransferMode::Move,
        disk_gb: body.disk_gb,
        ram_gb: body.ram_gb,
        cpu_cores: body.cpu_cores,
        username: body.windows_username,
        windows_password: body.windows_password,
        network_mode: NetworkMode::Local,
        bind_address: None,
        web_port: None,
        rdp_port: None,
        web_password: None,
    };
    let mut claimed_paths = vec![iso_path];
    if let Some(path) = payload_path {
        claimed_paths.push(path);
    }
    let mut upload_ids = vec![body.iso_upload_id.as_str()];
    if let Some(id) = body.payload_upload_id.as_deref() {
        upload_ids.push(id);
    }
    state
        .db
        .claim_uploads(&upload_ids, &principal.principal_id)
        .map_err(ApiError::conflict)?;
    let job = match state
        .jobs
        .enqueue_create_instance(JobActor::from(&principal), request)
    {
        Ok(job) => job,
        Err(error) => {
            let _ = state.db.release_upload_paths(&claimed_paths);
            return Err(job_error(error));
        }
    };
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_update_instance(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(mut request): Json<UpdateInstanceRequest>,
) -> ApiResult<Json<InstanceSummary>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    if request.instance_id != id {
        return Err(ApiError::bad_request(
            "instance identifier does not match the route",
        ));
    }
    // Dispatcher mode never publishes the legacy guest ports, but keeping them allocated
    // preserves compatibility with the desktop application.
    request.network_mode = NetworkMode::Local;
    request.bind_address = None;
    let instance = state
        .jobs
        .try_with_instance_lock(&id, || {
            engine::update_instance(&state.instances_root, request, true)
        })
        .map_err(ApiError::conflict)?
        .map_err(app_error)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            Some(&id),
            "instance.update",
            "success",
            "instance settings updated",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(instance))
}

async fn admin_delete_instance(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let instance = engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    if instance.runtime_state != RuntimeState::Stopped {
        return Err(ApiError::conflict("stop the instance before deleting it"));
    }
    let job = state
        .jobs
        .enqueue_delete_instance(JobActor::from(&principal), id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_lifecycle(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    let job = state
        .jobs
        .enqueue_lifecycle(JobActor::from(&principal), id, action)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_policy(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<InstancePolicy>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    Ok(Json(
        state.db.ensure_policy(&id).map_err(ApiError::internal)?,
    ))
}

async fn admin_update_policy(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PolicyUpdate>,
) -> ApiResult<Json<InstancePolicy>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    let policy = state
        .db
        .update_policy(&InstancePolicy {
            instance_id: id.clone(),
            fellow_snapshot_quota: body.fellow_snapshot_quota,
            max_snapshot_bytes: body.max_snapshot_bytes,
            fellow_can_start: body.fellow_can_start,
            fellow_can_stop: body.fellow_can_stop,
            fellow_can_restart: body.fellow_can_restart,
            fellow_can_snapshot: body.fellow_can_snapshot,
            auto_stop_minutes: body.auto_stop_minutes,
            updated_at: Utc::now().to_rfc3339(),
        })
        .map_err(ApiError::bad_request)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            Some(&id),
            "policy.update",
            "success",
            "fellow controls and snapshot quota updated",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(policy))
}

async fn admin_access(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Option<AccessGrant>>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    Ok(Json(
        state
            .db
            .access_grant_for_instance(&id)
            .map_err(ApiError::internal)?,
    ))
}

async fn admin_rotate_access(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AccessRequest>,
) -> ApiResult<Json<AccessSecretResponse>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    let revision = state
        .vault
        .import_instance_if_needed(&state.instances_root, &id)
        .map_err(ApiError::internal)?;
    if state
        .db
        .access_grant_for_instance(&id)
        .map_err(ApiError::internal)?
        .is_some()
    {
        state
            .db
            .revoke_access_grant(&id)
            .map_err(ApiError::internal)?;
    }
    let (grant, password, password_hash) =
        auth::new_access_grant(&id, &revision, body.username, body.expires_at)
            .map_err(ApiError::bad_request)?;
    state
        .db
        .insert_access_grant(&grant, &password_hash)
        .map_err(ApiError::internal)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            Some(&id),
            "access.rotate",
            "success",
            "workspace link and password rotated; prior sessions revoked",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(AccessSecretResponse {
        workspace_url: format!("{}/v/{}", state.public_base, grant.public_id),
        grant,
        password,
        shown_once: true,
    }))
}

async fn admin_revoke_access(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    state
        .db
        .revoke_access_grant(&id)
        .map_err(ApiError::internal)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            Some(&id),
            "access.revoke",
            "success",
            "workspace access revoked and sessions deleted",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_snapshots(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<SnapshotMetadata>>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    let path = instance_path(&state, &id)?;
    Ok(Json(snapshots::list(&path).map_err(app_error)?))
}

async fn admin_create_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<SnapshotCreateBody>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    let fellow_visible = body.fellow_visible.unwrap_or(false);
    let protected = body.protected.unwrap_or(true) || fellow_visible;
    let job = state
        .jobs
        .enqueue_snapshot(
            JobActor::from(&principal),
            id,
            body.name,
            body.note,
            body.restart_after,
            SnapshotOwner::Admin,
            protected,
            fellow_visible,
        )
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_update_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((id, snapshot_id)): Path<(String, String)>,
    Json(body): Json<SnapshotUpdateBody>,
) -> ApiResult<Json<SnapshotMetadata>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    state
        .jobs
        .try_with_instance_lock(&id, || {
            let path = instance_path(&state, &id)?;
            let _file_lock = storage::lock_instance(&path).map_err(app_error)?;
            let current = state
                .db
                .snapshot_record(&snapshot_id)
                .map_err(ApiError::internal)?
                .ok_or_else(|| ApiError::not_found("snapshot is not indexed"))?;
            if current.instance_id != id {
                return Err(ApiError::not_found("snapshot not found for this instance"));
            }
            let mut snapshot = snapshots::list(&path)
                .map_err(app_error)?
                .into_iter()
                .find(|value| value.id == snapshot_id)
                .ok_or_else(|| ApiError::not_found("snapshot metadata is missing"))?;
            if body.name.is_some() || body.note.is_some() {
                snapshot = snapshots::rename(
                    &path,
                    &snapshot_id,
                    body.name.as_deref().unwrap_or(&snapshot.name),
                    body.note.as_deref().unwrap_or(&snapshot.note),
                )
                .map_err(app_error)?;
            }
            let fellow_visible = body.fellow_visible.unwrap_or(current.fellow_visible);
            let protected = body.protected.unwrap_or(current.protected) || fellow_visible;
            snapshot = snapshots::update_metadata(
                &path,
                &snapshot_id,
                snapshot.owner,
                protected,
                fellow_visible,
                &snapshot.created_by,
                snapshot.credential_revision.clone(),
            )
            .map_err(app_error)?;
            state
                .db
                .update_snapshot_policy(&snapshot_id, protected, fellow_visible)
                .map_err(ApiError::internal)?;
            state
                .db
                .audit(
                    "admin",
                    &principal.principal_id,
                    Some(&id),
                    "snapshot.update",
                    "success",
                    &format!("snapshot {snapshot_id} metadata updated"),
                    None,
                )
                .map_err(ApiError::internal)?;
            Ok(Json(snapshot))
        })
        .map_err(ApiError::conflict)?
}

async fn admin_delete_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((id, snapshot_id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    state
        .jobs
        .try_with_instance_lock(&id, || {
            let path = instance_path(&state, &id)?;
            let _file_lock = storage::lock_instance(&path).map_err(app_error)?;
            ensure_snapshot_instance(&state, &id, &snapshot_id)?;
            snapshots::delete(&path, &snapshot_id).map_err(app_error)?;
            state
                .db
                .delete_snapshot_record(&snapshot_id)
                .map_err(ApiError::internal)?;
            state
                .db
                .audit(
                    "admin",
                    &principal.principal_id,
                    Some(&id),
                    "snapshot.delete",
                    "success",
                    &format!("snapshot {snapshot_id} deleted"),
                    None,
                )
                .map_err(ApiError::internal)?;
            Ok(StatusCode::NO_CONTENT)
        })
        .map_err(ApiError::conflict)?
}

async fn admin_restore_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path((id, snapshot_id)): Path<(String, String)>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    ensure_snapshot_instance(&state, &id, &snapshot_id)?;
    let job = state
        .jobs
        .enqueue_restore(JobActor::from(&principal), id, snapshot_id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_undo_restore(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let job = state
        .jobs
        .enqueue_undo(JobActor::from(&principal), id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_desktop(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<DesktopQuery>,
) -> ApiResult<Json<Value>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let protocol = query.protocol.as_deref().unwrap_or("rdp");
    desktop_url(&state, &principal, &id, protocol)
        .await
        .map(Json)
}

async fn admin_audit(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditEvent>>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    Ok(Json(
        state
            .db
            .list_audit(query.instance_id.as_deref(), query.limit.unwrap_or(200))
            .map_err(ApiError::internal)?,
    ))
}

async fn fellow_workspace(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<FellowWorkspace>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), false)?;
    let id = principal
        .instance_id
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("session is not assigned to an instance"))?;
    let instance = engine::get_instance(&state.instances_root, id).map_err(app_error)?;
    let policy = state.db.ensure_policy(id).map_err(ApiError::internal)?;
    let auto_stop = auto_stop_status(&instance, &policy);
    let snapshots = fellow_snapshots(&state, id)?;
    let undo = state
        .db
        .latest_undo(id, "fellow", &principal.principal_id)
        .map_err(ApiError::internal)?;
    let active_job = state
        .db
        .active_job_for_instance(id, "fellow", &principal.principal_id)
        .map_err(ApiError::internal)?;
    Ok(Json(FellowWorkspace {
        desktop_available: instance.runtime_state == RuntimeState::Running,
        instance,
        policy,
        auto_stop,
        snapshots,
        undo,
        active_job,
    }))
}

async fn fellow_lifecycle(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(action): Path<String>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?.to_string();
    let policy = state.db.ensure_policy(&id).map_err(ApiError::internal)?;
    let allowed = match action.as_str() {
        "start" => policy.fellow_can_start,
        "stop" => policy.fellow_can_stop,
        "restart" => policy.fellow_can_restart,
        _ => false,
    };
    if !allowed {
        return Err(ApiError::forbidden(
            "this VM control is disabled by an administrator",
        ));
    }
    let job = state
        .jobs
        .enqueue_lifecycle(JobActor::from(&principal), id, action)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn fellow_create_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<SnapshotCreateBody>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?.to_string();
    let policy = state.db.ensure_policy(&id).map_err(ApiError::internal)?;
    if !policy.fellow_can_snapshot {
        return Err(ApiError::forbidden(
            "snapshot controls are disabled by an administrator",
        ));
    }
    let job = state
        .jobs
        .enqueue_snapshot(
            JobActor::from(&principal),
            id,
            body.name,
            body.note,
            body.restart_after,
            SnapshotOwner::Fellow,
            false,
            false,
        )
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn fellow_rename_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(snapshot_id): Path<String>,
    Json(body): Json<SnapshotUpdateBody>,
) -> ApiResult<Json<SnapshotMetadata>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?;
    state
        .jobs
        .try_with_instance_lock(id, || {
            let record = fellow_owned_snapshot(&state, &principal, id, &snapshot_id)?;
            if record.protected {
                return Err(ApiError::forbidden("protected snapshots cannot be changed"));
            }
            let path = instance_path(&state, id)?;
            let _file_lock = storage::lock_instance(&path).map_err(app_error)?;
            let current = snapshots::list(&path)
                .map_err(app_error)?
                .into_iter()
                .find(|value| value.id == snapshot_id)
                .ok_or_else(|| ApiError::not_found("snapshot not found"))?;
            let snapshot = snapshots::rename(
                &path,
                &snapshot_id,
                body.name.as_deref().unwrap_or(&current.name),
                body.note.as_deref().unwrap_or(&current.note),
            )
            .map_err(app_error)?;
            state
                .db
                .audit(
                    "fellow",
                    &principal.principal_id,
                    Some(id),
                    "snapshot.rename",
                    "success",
                    &format!("snapshot {snapshot_id} renamed"),
                    None,
                )
                .map_err(ApiError::internal)?;
            Ok(Json(snapshot))
        })
        .map_err(ApiError::conflict)?
}

async fn fellow_delete_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(snapshot_id): Path<String>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?;
    state
        .jobs
        .try_with_instance_lock(id, || {
            let record = fellow_owned_snapshot(&state, &principal, id, &snapshot_id)?;
            if record.protected {
                return Err(ApiError::forbidden("protected snapshots cannot be deleted"));
            }
            let path = instance_path(&state, id)?;
            let _file_lock = storage::lock_instance(&path).map_err(app_error)?;
            snapshots::delete(&path, &snapshot_id).map_err(app_error)?;
            state
                .db
                .delete_snapshot_record(&snapshot_id)
                .map_err(ApiError::internal)?;
            state
                .db
                .audit(
                    "fellow",
                    &principal.principal_id,
                    Some(id),
                    "snapshot.delete",
                    "success",
                    &format!("snapshot {snapshot_id} deleted"),
                    None,
                )
                .map_err(ApiError::internal)?;
            Ok(StatusCode::NO_CONTENT)
        })
        .map_err(ApiError::conflict)?
}

async fn fellow_restore_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(snapshot_id): Path<String>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?.to_string();
    let record = state
        .db
        .snapshot_record(&snapshot_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("snapshot not found"))?;
    let permitted = record.instance_id == id
        && (record.owner_kind == "fellow" || (record.protected && record.fellow_visible));
    if !permitted {
        return Err(ApiError::forbidden(
            "this snapshot is not available in your workspace",
        ));
    }
    let job = state
        .jobs
        .enqueue_restore(JobActor::from(&principal), id, snapshot_id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn fellow_undo_restore(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?.to_string();
    let job = state
        .jobs
        .enqueue_undo(JobActor::from(&principal), id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn fellow_desktop(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?.to_string();
    desktop_url(&state, &principal, &id, "rdp").await.map(Json)
}

async fn upload_media(
    State(state): State<ServerState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<(StatusCode, Json<UploadResponse>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let upload_id = Uuid::new_v4().to_string();
    let staging = state.inbox_root.join(format!(".{upload_id}.partial"));
    let destination = state.inbox_root.join(&upload_id);
    async_fs::create_dir(&staging).await.map_err(|error| {
        ApiError::internal(format!(
            "could not create upload staging directory: {error}"
        ))
    })?;
    let result = async {
        let mut manifest: Option<UploadManifest> = None;
        let mut file_index = 0_usize;
        let mut total_bytes = 0_u64;
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|error| ApiError::bad_request(format!("invalid multipart upload: {error}")))?
        {
            match field.name() {
                Some("manifest") => {
                    if manifest.is_some() {
                        return Err(ApiError::bad_request(
                            "upload contains more than one manifest",
                        ));
                    }
                    let bytes = field.bytes().await.map_err(|error| {
                        ApiError::bad_request(format!("could not read upload manifest: {error}"))
                    })?;
                    if bytes.len() > 1024 * 1024 {
                        return Err(ApiError::bad_request("upload manifest is too large"));
                    }
                    manifest = Some(
                        serde_json::from_slice(&bytes)
                            .map_err(|_| ApiError::bad_request("upload manifest is invalid"))?,
                    );
                }
                Some("files") => {
                    let current_manifest = manifest.as_ref().ok_or_else(|| {
                        ApiError::bad_request("manifest must be sent before files")
                    })?;
                    let relative = current_manifest.paths.get(file_index).ok_or_else(|| {
                        ApiError::bad_request("upload contains more files than its manifest")
                    })?;
                    let relative = safe_relative_path(relative)?;
                    let output_path = staging.join(&relative);
                    if let Some(parent) = output_path.parent() {
                        async_fs::create_dir_all(parent)
                            .await
                            .map_err(|error| ApiError::internal(error.to_string()))?;
                    }
                    let mut output = async_fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(&output_path)
                        .await
                        .map_err(|error| {
                            ApiError::bad_request(format!(
                                "duplicate or invalid upload path: {error}"
                            ))
                        })?;
                    while let Some(chunk) = field.chunk().await.map_err(|error| {
                        ApiError::bad_request(format!("upload stream failed: {error}"))
                    })? {
                        total_bytes = total_bytes.saturating_add(chunk.len() as u64);
                        if total_bytes > state.upload_limit_bytes {
                            return Err(ApiError::bad_request(
                                "upload exceeds the configured server limit",
                            ));
                        }
                        output.write_all(&chunk).await.map_err(|error| {
                            ApiError::internal(format!("could not write upload: {error}"))
                        })?;
                    }
                    output.sync_all().await.map_err(|error| {
                        ApiError::internal(format!("could not commit upload: {error}"))
                    })?;
                    file_index += 1;
                }
                _ => {
                    return Err(ApiError::bad_request(
                        "upload contains an unknown multipart field",
                    ))
                }
            }
        }
        let manifest =
            manifest.ok_or_else(|| ApiError::bad_request("upload manifest is missing"))?;
        validate_upload_manifest(&manifest, file_index)?;
        let source_path = match manifest.kind.as_str() {
            "iso" | "payload-file" => staging.join(safe_relative_path(&manifest.paths[0])?),
            "payload-folder" => staging.clone(),
            _ => return Err(ApiError::bad_request("unsupported upload kind")),
        };
        async_fs::rename(&staging, &destination)
            .await
            .map_err(|error| ApiError::internal(format!("could not finalize upload: {error}")))?;
        let final_path = if manifest.kind == "payload-folder" {
            destination.clone()
        } else {
            destination.join(safe_relative_path(&manifest.paths[0])?)
        };
        state
            .db
            .insert_upload(
                &upload_id,
                &manifest.kind,
                &final_path,
                total_bytes,
                file_index as u64,
                &principal.principal_id,
            )
            .map_err(ApiError::internal)?;
        Ok(UploadResponse {
            id: upload_id.clone(),
            kind: manifest.kind,
            bytes: total_bytes,
            file_count: file_index as u64,
            display_name: source_path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("uploaded media")
                .to_string(),
        })
    }
    .await;
    if result.is_err() {
        let _ = async_fs::remove_dir_all(&staging).await;
        let _ = async_fs::remove_dir_all(&destination).await;
    }
    Ok((StatusCode::CREATED, Json(result?)))
}

async fn get_job(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<JobRecord>> {
    let principal = require_principal(&state, &headers, None, false)?;
    let job = state
        .db
        .job(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("job not found"))?;
    authorize_job(&principal, &job)?;
    Ok(Json(job))
}

async fn get_active_job(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<Option<JobRecord>>> {
    let principal = require_principal(&state, &headers, None, false)?;
    Ok(Json(
        state
            .db
            .active_job_for_actor(principal.role.as_str(), &principal.principal_id)
            .map_err(ApiError::internal)?,
    ))
}

async fn cancel_job(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, None, true)?;
    let job = state
        .db
        .job(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("job not found"))?;
    authorize_job(&principal, &job)?;
    state.jobs.cancel(&id).map_err(ApiError::conflict)?;
    Ok(StatusCode::ACCEPTED)
}

async fn update_job_restart(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<RestartAfterBody>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, None, true)?;
    let job = state
        .db
        .job(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("job not found"))?;
    authorize_job(&principal, &job)?;
    state
        .jobs
        .set_restart_after(&id, body.restart_after)
        .map_err(ApiError::conflict)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn desktop_url(
    state: &ServerState,
    principal: &Principal,
    instance_id: &str,
    protocol: &str,
) -> ApiResult<Value> {
    network::require_ready(state.require_network_guard).map_err(ApiError::conflict)?;
    let instance = engine::get_instance(&state.instances_root, instance_id).map_err(app_error)?;
    if instance.runtime_state != RuntimeState::Running {
        return Err(ApiError::conflict(
            "start the VM before opening the desktop",
        ));
    }
    if principal.role == PrincipalRole::Fellow && protocol != "rdp" {
        return Err(ApiError::forbidden(
            "workspace users may only use the RDP desktop",
        ));
    }
    let relay = docker::dispatcher_relay_host(&instance.config, protocol).map_err(app_error)?;
    let session_name = format!("{}-{}", principal.role.as_str(), &principal.session_id[..8]);
    let url = if protocol == "vnc" {
        state
            .guacamole
            .vnc_url(&session_name, &relay)
            .await
            .map_err(ApiError::conflict)?
    } else if protocol == "rdp" {
        let credential = state
            .db
            .active_credential(instance_id)
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::conflict("Windows credential has not been enrolled"))?;
        let (_, username, mut password) = state
            .vault
            .decrypt_revision(&credential.id)
            .map_err(ApiError::internal)?;
        let result = state
            .guacamole
            .rdp_url(&session_name, &relay, &username, &password)
            .await;
        password.zeroize();
        result.map_err(ApiError::conflict)?
    } else {
        return Err(ApiError::bad_request("desktop protocol must be rdp or vnc"));
    };
    state
        .db
        .audit(
            principal.role.as_str(),
            &principal.principal_id,
            Some(instance_id),
            "desktop.launch",
            "success",
            protocol,
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(json!({ "url": url, "expiresInSeconds": 60, "protocol": protocol }))
}

fn fellow_snapshots(state: &ServerState, instance_id: &str) -> ApiResult<Vec<FellowSnapshot>> {
    let path = instance_path(state, instance_id)?;
    let metadata = snapshots::list(&path).map_err(app_error)?;
    let records = state
        .db
        .snapshot_records_for_instance(instance_id)
        .map_err(ApiError::internal)?;
    let mut visible = Vec::new();
    for snapshot in metadata {
        let Some(record) = records
            .iter()
            .find(|record| record.snapshot_id == snapshot.id)
        else {
            continue;
        };
        let owned = record.owner_kind == "fellow";
        if !(owned || (record.protected && record.fellow_visible)) {
            continue;
        }
        visible.push(FellowSnapshot {
            reference: format!("snapshot:{}:{}", instance_id, snapshot.id),
            snapshot,
            owner_kind: record.owner_kind.clone(),
            protected: record.protected,
            fellow_visible: record.fellow_visible,
            can_edit: owned && !record.protected,
            can_delete: owned && !record.protected,
        });
    }
    Ok(visible)
}

fn fellow_owned_snapshot(
    state: &ServerState,
    principal: &Principal,
    instance_id: &str,
    snapshot_id: &str,
) -> ApiResult<SnapshotRecord> {
    let record = state
        .db
        .snapshot_record(snapshot_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("snapshot not found"))?;
    if record.instance_id != instance_id
        || record.owner_kind != "fellow"
        || principal.instance_id.as_deref() != Some(instance_id)
    {
        return Err(ApiError::forbidden(
            "you can only change snapshots created through your workspace",
        ));
    }
    Ok(record)
}

fn ensure_snapshot_instance(
    state: &ServerState,
    instance_id: &str,
    snapshot_id: &str,
) -> ApiResult<SnapshotRecord> {
    let record = state
        .db
        .snapshot_record(snapshot_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("snapshot not found"))?;
    if record.instance_id != instance_id {
        return Err(ApiError::not_found("snapshot not found for this instance"));
    }
    Ok(record)
}

fn instance_path(state: &ServerState, instance_id: &str) -> ApiResult<PathBuf> {
    storage::instance_path(&state.instances_root, instance_id).map_err(app_error)
}

fn fellow_instance(principal: &Principal) -> ApiResult<&str> {
    principal
        .instance_id
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("session is not assigned to an instance"))
}

fn authorize_job(principal: &Principal, job: &JobRecord) -> ApiResult<()> {
    if principal.role == PrincipalRole::Admin
        || (job.actor_kind == "fellow"
            && job.actor_id == principal.principal_id
            && job.instance_id == principal.instance_id)
    {
        Ok(())
    } else {
        Err(ApiError::forbidden("job does not belong to this session"))
    }
}

fn require_principal(
    state: &ServerState,
    headers: &HeaderMap,
    role: Option<PrincipalRole>,
    csrf_required: bool,
) -> ApiResult<Principal> {
    let token = cookie_value(headers, SESSION_COOKIE)
        .ok_or_else(|| ApiError::unauthorized("sign in is required"))?;
    let principal = state
        .auth
        .authenticate(&token)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthorized("session is invalid or expired"))?;
    if role
        .as_ref()
        .is_some_and(|expected| expected != &principal.role)
    {
        return Err(ApiError::forbidden("this account cannot use that endpoint"));
    }
    if csrf_required {
        let header_token = headers
            .get("x-windocker-csrf")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let cookie_token = cookie_value(headers, "windocker_csrf").unwrap_or_default();
        if header_token != cookie_token || !AuthService::verify_csrf(&principal, header_token) {
            return Err(ApiError::forbidden(
                "request verification token is missing or invalid",
            ));
        }
    }
    Ok(principal)
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name).then(|| value.to_string())
        })
}

fn safe_relative_path(value: &str) -> ApiResult<PathBuf> {
    if value.is_empty()
        || value.len() > 1024
        || value.contains('\\')
        || value.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request("upload path is invalid"));
    }
    let path = FsPath::new(value);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(ApiError::bad_request(
            "upload paths must be safe relative paths",
        ));
    }
    Ok(path.to_path_buf())
}

fn validate_upload_manifest(manifest: &UploadManifest, files_received: usize) -> ApiResult<()> {
    if manifest.paths.is_empty() || manifest.paths.len() != files_received {
        return Err(ApiError::bad_request(
            "upload file count does not match its manifest",
        ));
    }
    if manifest.paths.len() > 20_000 {
        return Err(ApiError::bad_request("upload contains too many files"));
    }
    let mut normalized = std::collections::HashSet::new();
    for path in &manifest.paths {
        let safe = safe_relative_path(path)?;
        if !normalized.insert(safe) {
            return Err(ApiError::bad_request(
                "upload manifest contains duplicate paths",
            ));
        }
    }
    match manifest.kind.as_str() {
        "iso" => {
            if manifest.paths.len() != 1
                || !manifest.paths[0].to_ascii_lowercase().ends_with(".iso")
            {
                return Err(ApiError::bad_request(
                    "ISO uploads must contain exactly one .iso file",
                ));
            }
        }
        "payload-file" if manifest.paths.len() != 1 => {
            return Err(ApiError::bad_request(
                "single-file payload must contain exactly one file",
            ))
        }
        "payload-folder" => {}
        "payload-file" => {}
        _ => {
            return Err(ApiError::bad_request(
                "upload kind must be iso, payload-file, or payload-folder",
            ))
        }
    }
    Ok(())
}

fn app_error(error: crate::error::AppError) -> ApiError {
    match error {
        crate::error::AppError::InstanceNotFound(_)
        | crate::error::AppError::SnapshotNotFound(_) => ApiError::not_found(error.to_string()),
        crate::error::AppError::InvalidState(_) => ApiError::conflict(error.to_string()),
        crate::error::AppError::Docker(_) | crate::error::AppError::Command(_) => {
            ApiError::conflict(error.to_string())
        }
        crate::error::AppError::Validation(_) => ApiError::bad_request(error.to_string()),
        _ => ApiError::internal(error.to_string()),
    }
}

fn job_error(error: String) -> ApiError {
    if error.contains("already active") || error.contains("no applicable restore") {
        ApiError::conflict(error)
    } else {
        ApiError::bad_request(error)
    }
}

impl LoginThrottle {
    fn check(&self, key: &str) -> ApiResult<()> {
        let now = Instant::now();
        let mut attempts = self.0.lock().unwrap();
        if let Some(attempt) = attempts.get_mut(key) {
            if let Some(until) = attempt.blocked_until {
                if now < until {
                    return Err(ApiError {
                        status: StatusCode::TOO_MANY_REQUESTS,
                        code: "rate_limited",
                        message: "too many sign-in attempts; wait before trying again".into(),
                    });
                }
                attempt.failures = 0;
                attempt.window_started = now;
                attempt.blocked_until = None;
            }
            if now.duration_since(attempt.window_started) > Duration::from_secs(15 * 60) {
                attempt.failures = 0;
                attempt.window_started = now;
            }
        }
        Ok(())
    }

    fn failure(&self, key: &str) {
        let now = Instant::now();
        let mut attempts = self.0.lock().unwrap();
        let attempt = attempts.entry(key.to_string()).or_insert(LoginAttempt {
            failures: 0,
            window_started: now,
            blocked_until: None,
        });
        attempt.failures += 1;
        if attempt.failures >= 10 {
            attempt.blocked_until = Some(now + Duration::from_secs(15 * 60));
        }
    }

    fn success(&self, key: &str) {
        self.0.lock().unwrap().remove(key);
    }
}

async fn security_headers(request: Request<Body>, next: Next) -> Response {
    let api_response = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(self), geolocation=(), usb=()"),
    );
    headers.insert("content-security-policy", HeaderValue::from_static("default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'"));
    if api_response {
        // Authentication responses can contain a one-time workspace password or
        // short-lived desktop URL and must never be retained by a browser cache or
        // intermediary.
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    }
    response
}

fn env_bool(name: &str, default: bool) -> bool {
    env::var(name)
        .ok()
        .map(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(default)
}

fn auto_stop_status(instance: &InstanceSummary, policy: &InstancePolicy) -> AutoStopStatus {
    let deadline = if instance.runtime_state == RuntimeState::Running {
        policy.auto_stop_minutes.and_then(|minutes| {
            docker::runtime_started_at(&instance.config)
                .ok()
                .flatten()
                .map(|started| started + ChronoDuration::minutes(i64::from(minutes)))
        })
    } else {
        None
    };
    AutoStopStatus {
        configured_minutes: policy.auto_stop_minutes,
        deadline: deadline.as_ref().map(|value| value.to_rfc3339()),
        remaining_seconds: deadline
            .as_ref()
            .map(|value| (*value - Utc::now()).num_seconds().max(0)),
    }
}

async fn auto_stop_monitor(state: ServerState) {
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let scan_state = state.clone();
        match tokio::task::spawn_blocking(move || enforce_auto_stop_limits(&scan_state)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(%error, "automatic power-down scan failed"),
            Err(error) => warn!(%error, "automatic power-down worker stopped unexpectedly"),
        }
    }
}

async fn network_guard_monitor(state: ServerState) {
    if !state.require_network_guard {
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_secs(3));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let scan_state = state.clone();
        match tokio::task::spawn_blocking(move || enforce_network_fail_closed(&scan_state)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(%error, "network fail-closed scan could not stop every VM"),
            Err(error) => warn!(%error, "network fail-closed worker stopped unexpectedly"),
        }
    }
}

fn enforce_network_fail_closed(state: &ServerState) -> Result<(), String> {
    let guard = network::status(true);
    if guard.healthy {
        return Ok(());
    }
    let running = engine::list_instances(&state.instances_root)
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|instance| {
            matches!(
                instance.runtime_state,
                RuntimeState::Running | RuntimeState::Paused
            )
        })
        .collect::<Vec<_>>();
    if running.is_empty() {
        return Ok(());
    }
    warn!(detail = %guard.detail, count = running.len(), "network isolation is unhealthy; stopping running VMs fail-closed");
    for instance in running {
        if state
            .db
            .active_job_for_instance_any(&instance.config.id)?
            .is_some()
        {
            continue;
        }
        match state.jobs.enqueue_lifecycle(
            JobActor {
                kind: "system".into(),
                id: "network-isolation".into(),
            },
            instance.config.id.clone(),
            "stop".into(),
        ) {
            Ok(job) => {
                info!(instance_id = %instance.config.id, job_id = %job.id, "queued fail-closed VM stop")
            }
            Err(error) if error.contains("another operation is already active") => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn enforce_auto_stop_limits(state: &ServerState) -> Result<(), String> {
    let now = Utc::now();
    for instance in
        engine::list_instances(&state.instances_root).map_err(|error| error.to_string())?
    {
        if instance.runtime_state != RuntimeState::Running {
            continue;
        }
        let policy = state.db.ensure_policy(&instance.config.id)?;
        let Some(minutes) = policy.auto_stop_minutes else {
            continue;
        };
        let Some(started) =
            docker::runtime_started_at(&instance.config).map_err(|error| error.to_string())?
        else {
            continue;
        };
        if started + ChronoDuration::minutes(i64::from(minutes)) > now {
            continue;
        }
        if state
            .db
            .active_job_for_instance_any(&instance.config.id)?
            .is_some()
        {
            continue;
        }
        match state.jobs.enqueue_lifecycle(
            JobActor {
                kind: "system".into(),
                id: "automatic-power-down".into(),
            },
            instance.config.id.clone(),
            "stop".into(),
        ) {
            Ok(job) => {
                info!(instance_id = %instance.config.id, job_id = %job.id, minutes, "queued automatic VM power-down")
            }
            Err(error) if error.contains("another operation is already active") => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler")
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
    info!("shutdown requested; active jobs remain durable and are reconciled on restart");
}

fn reconcile(state: &ServerState) -> Result<(), String> {
    for instance in
        engine::list_instances(&state.instances_root).map_err(|error| error.to_string())?
    {
        state.db.ensure_policy(&instance.config.id)?;
        let credential = state
            .vault
            .import_instance_if_needed(&state.instances_root, &instance.config.id)?;
        let path = storage::instance_path(&state.instances_root, &instance.config.id)
            .map_err(|error| error.to_string())?;
        docker::write_dispatcher_runtime_files(&path, &instance.config)
            .map_err(|error| error.to_string())?;
        for snapshot in snapshots::list(&path).map_err(|error| error.to_string())? {
            let revision = snapshot
                .credential_revision
                .clone()
                .or_else(|| Some(credential.clone()));
            let owner_kind = match snapshot.owner {
                SnapshotOwner::Admin => "admin",
                SnapshotOwner::Fellow => "fellow",
            };
            if snapshot.credential_revision.is_none() {
                let _ = snapshots::update_metadata(
                    &path,
                    &snapshot.id,
                    snapshot.owner,
                    snapshot.protected,
                    snapshot.fellow_visible,
                    if snapshot.created_by.is_empty() {
                        "migration"
                    } else {
                        &snapshot.created_by
                    },
                    revision.clone(),
                );
            }
            let owner_id = if snapshot.owner == SnapshotOwner::Fellow {
                instance.config.id.clone()
            } else if snapshot.created_by.is_empty() {
                "migration".into()
            } else {
                snapshot.created_by
            };
            state.db.upsert_snapshot(&SnapshotRecord {
                snapshot_id: snapshot.id,
                instance_id: instance.config.id.clone(),
                owner_kind: owner_kind.into(),
                owner_id,
                protected: snapshot.protected,
                fellow_visible: snapshot.fellow_visible,
                credential_revision: revision,
                created_at: snapshot.created_at,
            })?;
        }
    }
    state.db.purge_sessions()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_paths_cannot_escape_staging() {
        for path in [
            "../secret",
            "/etc/passwd",
            "folder/../../secret",
            "folder\\file",
            "folder/bad\nname",
        ] {
            assert!(safe_relative_path(path).is_err());
        }
        assert_eq!(
            safe_relative_path("drivers/tool.msi").unwrap(),
            PathBuf::from("drivers/tool.msi")
        );
    }

    #[test]
    fn private_preview_defaults_fail_closed() {
        assert!(env_bool(
            "A_WINDOCKER_TEST_VARIABLE_THAT_DOES_NOT_EXIST",
            true
        ));
    }

    #[test]
    fn login_throttle_enforces_a_source_wide_limit() {
        let throttle = LoginThrottle::default();
        for _ in 0..10 {
            throttle.check("all:192.0.2.20").unwrap();
            throttle.failure("all:192.0.2.20");
        }
        let error = throttle.check("all:192.0.2.20").unwrap_err();
        assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
    }
}
