use super::{
    access::{
        normalize_email, parse_networks, AccessConfig, AccessVerifier, IdentitySource,
        RequestIdentity, RequestSurface,
    },
    auth::{self, AuthService, RawSession, SESSION_COOKIE},
    cloudflare::{
        CloudflareSyncConfig, CloudflareSyncMode, CloudflareSyncOverview, CloudflareSyncPreview,
        CloudflareSyncService,
    },
    db::{
        AccessGrant, AdminAccount, AuditEvent, ControlDb, InstancePolicy, InstanceReadiness,
        JobRecord, PresenceRecord, Principal, PrincipalRole, RestoreRecord, SnapshotRecord,
    },
    guacamole::GuacamoleBroker,
    jobs::{JobActor, JobManager},
    media::{MediaCatalog, MediaIndex, MediaKind},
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
    extract::{ConnectInfo, Extension, Path, Query, State},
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
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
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
    access: AccessVerifier,
    media: MediaCatalog,
    instances_root: PathBuf,
    fellow_public_base: String,
    require_network_guard: bool,
    login_throttle: LoginThrottle,
    cloudflare: CloudflareSyncService,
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
    admin_public_base: String,
    fellow_public_base: String,
    media_root: PathBuf,
    secure_cookie: bool,
    require_network_guard: bool,
    master_key: String,
    guacamole_secret: String,
    guacamole_internal: String,
    guacamole_admin_public: String,
    guacamole_fellow_public: String,
    guacamole_local_public: String,
    access: AccessConfig,
    cloudflare: CloudflareSyncConfig,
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
    let db = ControlDb::open(&config.data_root)?;
    let auth = AuthService::new(db.clone(), config.secure_cookie);
    bootstrap_admin(&auth, &db)?;
    let vault = SecretVault::from_base64(db.clone(), &config.master_key)?;
    let guacamole = GuacamoleBroker::new(
        config.guacamole_internal.clone(),
        config.guacamole_admin_public.clone(),
        config.guacamole_fellow_public.clone(),
        config.guacamole_local_public.clone(),
        &config.guacamole_secret,
    )?;
    let access = AccessVerifier::new(config.access.clone())?;
    let cloudflare = CloudflareSyncService::new(
        db.clone(),
        config.cloudflare.clone(),
        config.data_root.clone(),
    )?;
    let media = MediaCatalog::new(config.media_root.clone(), &config.data_root)?;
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
        access,
        media,
        instances_root: config.instances_root.clone(),
        fellow_public_base: config.fellow_public_base.clone(),
        require_network_guard: config.require_network_guard,
        login_throttle: LoginThrottle::default(),
        cloudflare: cloudflare.clone(),
    };
    reconcile(&state)?;
    tokio::spawn(auto_stop_monitor(state.clone()));
    tokio::spawn(network_guard_monitor(state.clone()));
    tokio::spawn(cloudflare.monitor());

    let api = api_router(state.clone());
    let index = config.web_root.join("index.html");
    let static_files = ServeDir::new(&config.web_root).fallback(ServeFile::new(index));
    let app = Router::new()
        .nest("/api/v1", api)
        .fallback_service(static_files)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_identity_gate,
        ))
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
    Router::new()
        .route("/healthz", get(health))
        .route("/setup", get(setup_status))
        .route("/auth/admin/login", post(admin_login))
        .route("/auth/admin/change-password", post(admin_change_password))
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
        .route("/admin/instances/:id/finalize", post(admin_finalize))
        .route(
            "/admin/instances/:id/credentials/reveal",
            post(admin_reveal_credentials),
        )
        .route(
            "/admin/instances/:id/presence",
            get(admin_presence).post(admin_presence_heartbeat),
        )
        .route("/admin/media", get(admin_media).post(admin_rescan_media))
        .route(
            "/admin/admins",
            get(admin_accounts).post(admin_create_account),
        )
        .route("/admin/admins/:id", patch(admin_update_account))
        .route(
            "/admin/admins/:id/reset-password",
            post(admin_reset_password),
        )
        .route("/admin/health", get(admin_health))
        .route("/admin/cloudflare-sync", get(admin_cloudflare_sync))
        .route(
            "/admin/cloudflare-sync/test",
            post(admin_cloudflare_sync_test),
        )
        .route(
            "/admin/cloudflare-sync/retry",
            post(admin_cloudflare_sync_retry),
        )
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
        .route("/fellow/presence", post(fellow_presence))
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
        let admin_public_base = env::var("WINDOCKER_ADMIN_PUBLIC_BASE")
            .unwrap_or_else(|_| "https://admin-vms.ellisoneitel.com".into())
            .trim_end_matches('/')
            .to_string();
        let fellow_public_base = env::var("WINDOCKER_FELLOW_PUBLIC_BASE")
            .unwrap_or_else(|_| "https://vms.ellisoneitel.com".into())
            .trim_end_matches('/')
            .to_string();
        if (!admin_public_base.starts_with("https://")
            || !fellow_public_base.starts_with("https://"))
            && !env_bool("WINDOCKER_ALLOW_INSECURE_HTTP", false)
        {
            return Err("public bases must use https:// (set WINDOCKER_ALLOW_INSECURE_HTTP only for local development)".into());
        }
        let master_key = env::var("WINDOCKER_MASTER_KEY").map_err(|_| {
            "WINDOCKER_MASTER_KEY is required; generate 32 random bytes and base64-encode them"
                .to_string()
        })?;
        let guacamole_secret = env::var("GUACAMOLE_JSON_SECRET").map_err(|_| {
            "GUACAMOLE_JSON_SECRET is required; generate 16 random bytes and hex-encode them"
                .to_string()
        })?;
        let admin_host = env::var("WINDOCKER_ADMIN_HOST")
            .unwrap_or_else(|_| "admin-vms.ellisoneitel.com".into());
        let fellow_host =
            env::var("WINDOCKER_FELLOW_HOST").unwrap_or_else(|_| "vms.ellisoneitel.com".into());
        let local_admin_host =
            env::var("WINDOCKER_LOCAL_ADMIN_HOST").unwrap_or_else(|_| "10.0.0.148".into());
        let access = AccessConfig {
            required: env_bool("WINDOCKER_CLOUDFLARE_REQUIRED", true),
            team_domain: env::var("WINDOCKER_CF_TEAM_DOMAIN")
                .unwrap_or_else(|_| "https://ellisoneitel.cloudflareaccess.com".into()),
            admin_audience: env::var("WINDOCKER_CF_ADMIN_AUD").unwrap_or_default(),
            fellow_audience: env::var("WINDOCKER_CF_FELLOW_AUD").unwrap_or_default(),
            admin_host: admin_host.clone(),
            fellow_host: fellow_host.clone(),
            local_admin_host,
            trusted_proxies: parse_networks(
                &env::var("WINDOCKER_TRUSTED_PROXY_CIDRS")
                    .unwrap_or_else(|_| "172.30.10.0/24".into()),
                "WINDOCKER_TRUSTED_PROXY_CIDRS",
            )?,
            lan_networks: parse_networks(
                &env::var("WINDOCKER_LAN_CIDRS").unwrap_or_else(|_| "10.0.0.0/24".into()),
                "WINDOCKER_LAN_CIDRS",
            )?,
        };
        let cloudflare_mode = CloudflareSyncMode::parse(
            &env::var("WINDOCKER_CF_SYNC_MODE").unwrap_or_else(|_| "disabled".into()),
        )?;
        let cloudflare_interval = env::var("WINDOCKER_CF_SYNC_INTERVAL_SECONDS")
            .unwrap_or_else(|_| "60".into())
            .parse::<u64>()
            .map_err(|_| "WINDOCKER_CF_SYNC_INTERVAL_SECONDS must be an integer".to_string())?;
        if !(30..=3600).contains(&cloudflare_interval) {
            return Err("WINDOCKER_CF_SYNC_INTERVAL_SECONDS must be between 30 and 3600".into());
        }
        let account_id = env::var("WINDOCKER_CF_ACCOUNT_ID")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let cloudflare = CloudflareSyncConfig::production(
            cloudflare_mode,
            account_id,
            PathBuf::from(env::var("WINDOCKER_CF_API_TOKEN_FILE").unwrap_or_else(|_| {
                data_root
                    .join("secrets/cloudflare-access-policy-token")
                    .to_string_lossy()
                    .into_owned()
            })),
            admin_host,
            fellow_host,
            access.admin_audience.clone(),
            access.fellow_audience.clone(),
            Duration::from_secs(cloudflare_interval),
        );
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
            guacamole_admin_public: env::var("GUACAMOLE_ADMIN_PUBLIC_URL")
                .unwrap_or_else(|_| format!("{admin_public_base}/guacamole")),
            guacamole_fellow_public: env::var("GUACAMOLE_FELLOW_PUBLIC_URL")
                .unwrap_or_else(|_| format!("{fellow_public_base}/guacamole")),
            guacamole_local_public: env::var("GUACAMOLE_LOCAL_PUBLIC_URL")
                .unwrap_or_else(|_| "https://10.0.0.148:8443/guacamole".into()),
            secure_cookie: env_bool("WINDOCKER_SECURE_COOKIE", true),
            require_network_guard: env_bool("WINDOCKER_REQUIRE_NETWORK_GUARD", true),
            media_root: PathBuf::from(
                env::var("WINDOCKER_MEDIA_ROOT").unwrap_or_else(|_| "/srv/windocker/media".into()),
            ),
            admin_public_base,
            fellow_public_base,
            data_root,
            master_key,
            guacamole_secret,
            access,
            cloudflare,
        })
    }
}

fn bootstrap_admin(auth: &AuthService, db: &ControlDb) -> Result<(), String> {
    let email = env::var("WINDOCKER_BOOTSTRAP_EMAIL").ok();
    let display_name = env::var("WINDOCKER_BOOTSTRAP_DISPLAY_NAME")
        .unwrap_or_else(|_| "Bootstrap administrator".into());
    let password = env::var("WINDOCKER_BOOTSTRAP_PASSWORD").ok();
    match (email, password) {
        (Some(email), Some(password)) => {
            if auth.bootstrap_admin(&email, &display_name, &password)? {
                info!(email, "created bootstrap administrator");
            }
            Ok(())
        }
        (None, None) => {
            if db.has_admin()? {
                Ok(())
            } else {
                Err("no administrator exists; set WINDOCKER_BOOTSTRAP_EMAIL and WINDOCKER_BOOTSTRAP_PASSWORD for the first start".into())
            }
        }
        _ => Err("set both WINDOCKER_BOOTSTRAP_EMAIL and WINDOCKER_BOOTSTRAP_PASSWORD, or neither after bootstrap".into()),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginRequest {
    email: String,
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
    identity_email: Option<String>,
    admin_override: bool,
    must_change_password: bool,
    csrf_token: String,
    expires_at: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupResponse {
    initialized: bool,
    server_demo: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicHealthResponse {
    status: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminHealthResponse {
    status: &'static str,
    database: bool,
    docker: bool,
    kvm: bool,
    network_guard: NetworkGuardStatus,
    media_root: String,
    cloudflare_sync: CloudflareSyncOverview,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminInstance {
    instance: InstanceSummary,
    policy: InstancePolicy,
    readiness: InstanceReadiness,
    presence: Vec<PresenceRecord>,
    auto_stop: AutoStopStatus,
    access: Option<AccessGrant>,
    undo: Option<RestoreRecord>,
    active_job: Option<JobRecord>,
    cloudflare_access_status: String,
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
    iso_media_id: String,
    package_media_id: String,
    disk_gb: u16,
    ram_gb: u16,
    cpu_cores: u16,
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
    clipboard_allowed: bool,
    clipboard_default: bool,
    auto_stop_minutes: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccessRequest {
    username: Option<String>,
    assigned_email: String,
    expires_at: Option<i64>,
    override_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangePasswordRequest {
    current_password: String,
    new_password: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdminAccountCreateRequest {
    email: String,
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct AdminAccountUpdateRequest {
    active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReauthenticateRequest {
    current_password: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OneTimePasswordResponse {
    account: AdminAccountResponse,
    temporary_password: String,
    shown_once: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CredentialRevealResponse {
    username: String,
    password: String,
    shown_once: bool,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ActiveSessionAcknowledgement {
    #[serde(default)]
    acknowledge_active_session: bool,
}

type ActionQuery = ActiveSessionAcknowledgement;

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct FinalizeRequest {
    #[serde(default)]
    acknowledge_active_session: bool,
    #[serde(default)]
    confirm_windows_11_pro: bool,
    #[serde(default)]
    confirm_pacific_time: bool,
    #[serde(default)]
    confirm_package_present: bool,
    #[serde(default)]
    confirm_rdp_desktop: bool,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PresenceHeartbeat {
    #[serde(default)]
    desktop_connected: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccessSecretResponse {
    grant: AccessGrant,
    password: String,
    workspace_url: String,
    shown_once: bool,
    cloudflare_access_status: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminAccountResponse {
    #[serde(flatten)]
    account: AdminAccount,
    cloudflare_status: String,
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
    #[serde(default)]
    acknowledge_active_session: bool,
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
    clipboard: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    instance_id: Option<String>,
    limit: Option<u32>,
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
    readiness: InstanceReadiness,
    policy: InstancePolicy,
    auto_stop: AutoStopStatus,
    snapshots: Vec<FellowSnapshot>,
    undo: Option<RestoreRecord>,
    desktop_available: bool,
    active_job: Option<JobRecord>,
    presence: Vec<PresenceRecord>,
    admin_connected: bool,
}

async fn request_identity_gate(
    State(state): State<ServerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let identity = match state.access.verify(request.headers(), peer).await {
        Ok(identity) => identity,
        Err(message) => return ApiError::unauthorized(message).into_response(),
    };
    let path = request.uri().path();
    let wrong_surface = match identity.surface {
        RequestSurface::Admin => {
            path.starts_with("/v/")
                || path.starts_with("/api/v1/fellow/")
                || path == "/api/v1/auth/fellow/login"
        }
        RequestSurface::Fellow => {
            path.starts_with("/api/v1/admin/")
                || path == "/api/v1/auth/admin/login"
                || path == "/api/v1/auth/admin/change-password"
                || path == "/api/v1/setup"
                || (!path.starts_with("/v/")
                    && !path.starts_with("/assets/")
                    && !path.starts_with("/api/v1/")
                    && path != "/favicon.ico")
        }
    };
    if wrong_surface {
        return ApiError::not_found("this route is not available on this hostname").into_response();
    }

    if let Some(token) = cookie_value(request.headers(), SESSION_COOKIE) {
        match state.auth.authenticate(&token) {
            Ok(Some(principal)) => {
                if identity.source == IdentitySource::CloudflareAccess
                    && (principal.identity_email.as_deref() != identity.email.as_deref()
                        || principal.identity_subject.as_deref() != identity.subject.as_deref())
                {
                    return ApiError::unauthorized(
                        "the active session belongs to a different verified identity",
                    )
                    .into_response();
                }
                if identity.source == IdentitySource::LanFallback
                    && principal.role != PrincipalRole::Admin
                {
                    return ApiError::forbidden(
                        "fellow workspaces are not available through the LAN fallback",
                    )
                    .into_response();
                }
                if principal.role == PrincipalRole::Admin
                    && !matches!(
                        path,
                        "/api/v1/auth/session"
                            | "/api/v1/auth/logout"
                            | "/api/v1/auth/admin/change-password"
                            | "/api/v1/healthz"
                    )
                {
                    match state.db.admin_by_id(&principal.principal_id) {
                        Ok(Some(account)) if account.must_change_password => {
                            return ApiError::forbidden(
                                "change the bootstrap administrator password before continuing",
                            )
                            .into_response()
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            return ApiError::unauthorized("administrator no longer exists")
                                .into_response()
                        }
                        Err(error) => return ApiError::internal(error).into_response(),
                    }
                }
            }
            Ok(None) => {}
            Err(error) => return ApiError::internal(error).into_response(),
        }
    }
    request.extensions_mut().insert(identity);
    next.run(request).await
}

async fn health() -> Json<PublicHealthResponse> {
    Json(PublicHealthResponse { status: "ok" })
}

async fn admin_health(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<AdminHealthResponse>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    let host = docker::host_info(&state.instances_root);
    let guard = network::status(state.require_network_guard);
    Ok(Json(AdminHealthResponse {
        status: if host.docker_accessible && host.kvm_available && guard.healthy {
            "ready"
        } else {
            "degraded"
        },
        database: state.db.connect().is_ok(),
        docker: host.docker_accessible,
        kvm: host.kvm_available,
        network_guard: guard,
        media_root: state.media.root().to_string_lossy().into_owned(),
        cloudflare_sync: state.cloudflare.overview().map_err(ApiError::internal)?,
    }))
}

async fn admin_cloudflare_sync(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<CloudflareSyncOverview>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    Ok(Json(
        state.cloudflare.overview().map_err(ApiError::internal)?,
    ))
}

async fn admin_cloudflare_sync_test(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<CloudflareSyncPreview>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let preview = state
        .cloudflare
        .test_connection()
        .await
        .map_err(ApiError::conflict)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "cloudflare.test",
            "success",
            "Cloudflare Access discovery and policy safety validation completed without writes",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(preview))
}

async fn admin_cloudflare_sync_retry(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<CloudflareSyncOverview>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let overview = state
        .cloudflare
        .reconcile_now()
        .await
        .map_err(ApiError::conflict)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "cloudflare.retry",
            "success",
            "administrator requested an immediate Cloudflare Access reconciliation",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(overview))
}

async fn setup_status(State(state): State<ServerState>) -> ApiResult<Json<SetupResponse>> {
    Ok(Json(SetupResponse {
        initialized: state.db.has_admin().map_err(ApiError::internal)?,
        server_demo: true,
    }))
}

async fn admin_login(
    State(state): State<ServerState>,
    Extension(identity): Extension<RequestIdentity>,
    Json(request): Json<LoginRequest>,
) -> ApiResult<Response> {
    let ip_key = format!("all:{}", identity.client_ip);
    let key = format!(
        "admin:{}:{}",
        identity.client_ip,
        request.email.to_ascii_lowercase()
    );
    state.login_throttle.check(&ip_key)?;
    state.login_throttle.check(&key)?;
    match state.auth.login_admin(
        &request.email,
        &request.password,
        identity.email.as_deref(),
        identity.subject.as_deref(),
    ) {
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
                Some(&identity.client_ip.to_string()),
            );
            Ok(session_response(&state, session)?)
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
                Some(&identity.client_ip.to_string()),
            );
            Err(ApiError::unauthorized("invalid email or password"))
        }
    }
}

async fn admin_change_password(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(request): Json<ChangePasswordRequest>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let account = state
        .db
        .admin_by_id(&principal.principal_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthorized("administrator no longer exists"))?;
    let (_, current_hash, _) = state
        .db
        .admin_hash(&account.email)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthorized("administrator is inactive"))?;
    if !auth::verify_password_hash(&request.current_password, &current_hash) {
        return Err(ApiError::unauthorized("current password is incorrect"));
    }
    let new_hash = auth::hash_password(&request.new_password).map_err(ApiError::bad_request)?;
    state
        .db
        .update_admin_password(&principal.principal_id, &new_hash, false, false)
        .map_err(ApiError::internal)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "admin.password.change",
            "success",
            "administrator changed their password",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn fellow_login(
    State(state): State<ServerState>,
    Extension(identity): Extension<RequestIdentity>,
    Json(request): Json<FellowLoginRequest>,
) -> ApiResult<Response> {
    let verified_email = identity
        .email
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("a verified email identity is required"))?;
    let ip_key = format!("all:{}", identity.client_ip);
    let key = format!("fellow:{}:{}", identity.client_ip, request.public_id);
    state.login_throttle.check(&ip_key)?;
    state.login_throttle.check(&key)?;
    match state.auth.login_fellow(
        &request.public_id,
        &request.username,
        &request.password,
        verified_email,
        identity.subject.as_deref(),
    ) {
        Ok(session) => {
            state.login_throttle.success(&ip_key);
            state.login_throttle.success(&key);
            let actor_kind = if session.principal.admin_override {
                "admin"
            } else {
                "fellow"
            };
            let detail = if session.principal.admin_override {
                format!(
                    "administrator {} entered the fellow workspace using the support override",
                    verified_email
                )
            } else {
                "workspace user signed in".into()
            };
            let _ = state.db.audit(
                actor_kind,
                &session.principal.principal_id,
                session.principal.instance_id.as_deref(),
                "auth.login",
                "success",
                &detail,
                Some(&identity.client_ip.to_string()),
            );
            Ok(session_response(&state, session)?)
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
                Some(&identity.client_ip.to_string()),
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
        role: principal.role.clone(),
        instance_id: principal.instance_id.clone(),
        identity_email: principal.identity_email.clone(),
        admin_override: principal.admin_override,
        must_change_password: state
            .db
            .admin_by_id(&principal.principal_id)
            .map_err(ApiError::internal)?
            .is_some_and(|account| account.must_change_password),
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

fn session_response(state: &ServerState, session: RawSession) -> ApiResult<Response> {
    let max_age = (session.principal.expires_at - Utc::now().timestamp()).max(0);
    let secure = if state.auth.secure_cookie() {
        "; Secure"
    } else {
        ""
    };
    let csrf = session.csrf;
    let body = SessionResponse {
        role: session.principal.role.clone(),
        instance_id: session.principal.instance_id.clone(),
        identity_email: session.principal.identity_email.clone(),
        admin_override: session.principal.admin_override,
        must_change_password: state
            .db
            .admin_by_id(&session.principal.principal_id)
            .map_err(ApiError::internal)?
            .is_some_and(|account| account.must_change_password),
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
    Ok(response)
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
    let package_staged = instance.config.payload.kind == PayloadKind::File;
    let access = state
        .db
        .access_grant_for_instance(&instance.config.id)
        .map_err(ApiError::internal)?;
    let cloudflare_membership_required = access.as_ref().is_some_and(|grant| {
        grant.enabled
            && grant
                .expires_at
                .is_none_or(|expires_at| expires_at > Utc::now().timestamp())
    });
    Ok(AdminInstance {
        policy,
        readiness: state
            .db
            .ensure_readiness(&instance.config.id, package_staged)
            .map_err(ApiError::internal)?,
        presence: state
            .db
            .list_presence(&instance.config.id)
            .map_err(ApiError::internal)?,
        auto_stop,
        access,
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
        cloudflare_access_status: state
            .cloudflare
            .membership_status(cloudflare_membership_required),
        instance,
    })
}

async fn admin_create_instance(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<AdminCreateRequest>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let (iso, iso_path) = state
        .media
        .resolve(&body.iso_media_id, MediaKind::Iso)
        .map_err(ApiError::bad_request)?;
    let (package, package_path) = state
        .media
        .resolve(&body.package_media_id, MediaKind::Package)
        .map_err(ApiError::bad_request)?;
    let windows_password = auth::generated_password();
    let request = CreateInstanceRequest {
        name: body.name,
        description: body.description,
        iso_path: iso_path.to_string_lossy().into_owned(),
        iso_transfer: TransferMode::Reference,
        payload_kind: PayloadKind::File,
        payload_path: Some(package_path.to_string_lossy().into_owned()),
        payload_transfer: TransferMode::Copy,
        disk_gb: body.disk_gb,
        ram_gb: body.ram_gb,
        cpu_cores: body.cpu_cores,
        username: "winDocker".into(),
        windows_password,
        network_mode: NetworkMode::Local,
        bind_address: None,
        web_port: None,
        rdp_port: None,
        web_password: None,
        iso_media_id: Some(iso.id),
        package_media_id: Some(package.id),
    };
    let job = state
        .jobs
        .enqueue_create_instance(JobActor::from(&principal), request)
        .map_err(job_error)?;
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
    Query(query): Query<ActionQuery>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let instance = engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    require_presence_ack(&state, &id, query.acknowledge_active_session)?;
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
    Query(query): Query<ActionQuery>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    if matches!(action.as_str(), "stop" | "restart") {
        require_presence_ack(&state, &id, query.acknowledge_active_session)?;
    }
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
            clipboard_allowed: body.clipboard_allowed,
            clipboard_default: body.clipboard_default && body.clipboard_allowed,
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
    let instance = engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    let readiness = state
        .db
        .ensure_readiness(&id, instance.config.payload.kind == PayloadKind::File)
        .map_err(ApiError::internal)?;
    let assignment_overridden = !matches!(readiness.state.as_str(), "ready" | "assigned");
    if assignment_overridden {
        let reason = body.override_reason.as_deref().ok_or_else(|| {
            ApiError::conflict(
                "this VM is not Ready; provide an explicit assignment override reason to continue",
            )
        })?;
        state
            .db
            .record_assignment_override(&id, reason, &principal.principal_id)
            .map_err(ApiError::bad_request)?;
        state
            .db
            .audit(
                "admin",
                &principal.principal_id,
                Some(&id),
                "assignment.override",
                "warning",
                reason,
                None,
            )
            .map_err(ApiError::internal)?;
    }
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
    let (grant, password, password_hash) = auth::new_access_grant(
        &id,
        &revision,
        body.username,
        body.assigned_email,
        body.expires_at,
    )
    .map_err(ApiError::bad_request)?;
    state
        .db
        .insert_access_grant(&grant, &password_hash)
        .map_err(ApiError::internal)?;
    state.cloudflare.wake();
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            Some(&id),
            "access.rotate",
            "success",
            &format!(
                "workspace assigned to {}; link and password rotated; prior sessions revoked",
                grant.assigned_email
            ),
            None,
        )
        .map_err(ApiError::internal)?;
    let response = Json(AccessSecretResponse {
        workspace_url: format!("{}/v/{}", state.fellow_public_base, grant.public_id),
        grant,
        password,
        shown_once: true,
        cloudflare_access_status: state.cloudflare.membership_status(true),
    });
    if !assignment_overridden {
        state
            .db
            .update_readiness(
                &id,
                "assigned",
                readiness.package_staged,
                readiness.rdp_verified,
                readiness.media_detached,
                readiness.baseline_snapshot_id.as_deref(),
            )
            .map_err(ApiError::internal)?;
    }
    Ok(response)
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
    state.cloudflare.wake();
    if let Some(instance) = engine::list_instances(&state.instances_root)
        .map_err(app_error)?
        .into_iter()
        .find(|instance| instance.config.id == id)
    {
        let readiness = state
            .db
            .ensure_readiness(&id, instance.config.payload.kind == PayloadKind::File)
            .map_err(ApiError::internal)?;
        if readiness.state == "assigned" {
            let complete = readiness.package_staged
                && readiness.rdp_verified
                && readiness.media_detached
                && readiness.baseline_snapshot_id.is_some()
                && instance.config.provisioning_finalized;
            state
                .db
                .update_readiness(
                    &id,
                    if complete { "ready" } else { "needs-attention" },
                    readiness.package_staged,
                    readiness.rdp_verified,
                    readiness.media_detached,
                    readiness.baseline_snapshot_id.as_deref(),
                )
                .map_err(ApiError::internal)?;
        }
    }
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
    require_presence_ack(&state, &id, body.acknowledge_active_session)?;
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
            let readiness = state
                .db
                .ensure_readiness(&id, true)
                .map_err(ApiError::internal)?;
            if readiness.baseline_snapshot_id.as_deref() == Some(snapshot_id.as_str())
                && body.protected == Some(false)
            {
                return Err(ApiError::conflict(
                    "the readiness baseline must remain protected",
                ));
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
            let readiness = state
                .db
                .ensure_readiness(&id, true)
                .map_err(ApiError::internal)?;
            if readiness.baseline_snapshot_id.as_deref() == Some(snapshot_id.as_str()) {
                return Err(ApiError::conflict(
                    "the readiness baseline cannot be deleted while it defines this VM's Ready state",
                ));
            }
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
    Query(query): Query<ActionQuery>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    require_presence_ack(&state, &id, query.acknowledge_active_session)?;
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
    Query(query): Query<ActionQuery>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    require_presence_ack(&state, &id, query.acknowledge_active_session)?;
    let job = state
        .jobs
        .enqueue_undo(JobActor::from(&principal), id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_desktop(
    State(state): State<ServerState>,
    Extension(identity): Extension<RequestIdentity>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<DesktopQuery>,
) -> ApiResult<Json<Value>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let protocol = query.protocol.as_deref().unwrap_or("rdp");
    desktop_url(
        &state,
        &principal,
        &id,
        protocol,
        query.clipboard.unwrap_or(true),
        identity.source == IdentitySource::LanFallback,
    )
    .await
    .map(Json)
}

async fn admin_finalize(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<FinalizeRequest>,
) -> ApiResult<(StatusCode, Json<JobRecord>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    require_presence_ack(&state, &id, body.acknowledge_active_session)?;
    if !body.confirm_windows_11_pro
        || !body.confirm_pacific_time
        || !body.confirm_package_present
        || !body.confirm_rdp_desktop
    {
        return Err(ApiError::bad_request(
            "confirm Windows 11 Pro, Pacific time, the staged package, and a successful encrypted RDP desktop before finalizing",
        ));
    }
    let instance = engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    if instance.runtime_state != RuntimeState::Stopped {
        return Err(ApiError::conflict(
            "stop the VM after validating Windows before finalizing it",
        ));
    }
    let readiness = state
        .db
        .ensure_readiness(&id, instance.config.payload.kind == PayloadKind::File)
        .map_err(ApiError::internal)?;
    if !readiness.package_staged {
        return Err(ApiError::conflict(
            "the required application package is not staged in this VM",
        ));
    }
    state
        .db
        .update_readiness(
            &id,
            "preparing",
            readiness.package_staged,
            true,
            false,
            readiness.baseline_snapshot_id.as_deref(),
        )
        .map_err(ApiError::internal)?;
    let job = state
        .jobs
        .enqueue_finalize(JobActor::from(&principal), id)
        .map_err(job_error)?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

async fn admin_reveal_credentials(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ReauthenticateRequest>,
) -> ApiResult<Json<CredentialRevealResponse>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    reauthenticate_admin(&state, &principal, &body.current_password)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    let credential = state
        .db
        .active_credential(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::conflict("Windows credential has not been enrolled"))?;
    let (_, username, password) = state
        .vault
        .decrypt_revision(&credential.id)
        .map_err(ApiError::internal)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            Some(&id),
            "credential.reveal",
            "success",
            "Windows credential revealed after administrator reauthentication",
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(CredentialRevealResponse {
        username,
        password,
        shown_once: true,
    }))
}

async fn admin_presence(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<PresenceRecord>>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    Ok(Json(
        state.db.list_presence(&id).map_err(ApiError::internal)?,
    ))
}

async fn admin_presence_heartbeat(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PresenceHeartbeat>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    engine::get_instance(&state.instances_root, &id).map_err(app_error)?;
    heartbeat(&state, &principal, &id, body.desktop_connected)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_media(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<MediaIndex>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    Ok(Json(state.media.read().map_err(ApiError::internal)?))
}

async fn admin_rescan_media(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<MediaIndex>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let catalog = state.media.clone();
    let index = tokio::task::spawn_blocking(move || catalog.rescan())
        .await
        .map_err(|error| ApiError::internal(format!("media scan worker failed: {error}")))?
        .map_err(ApiError::bad_request)?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "media.rescan",
            "success",
            &format!("indexed {} read-only server media files", index.items.len()),
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(index))
}

async fn admin_accounts(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<AdminAccountResponse>>> {
    require_principal(&state, &headers, Some(PrincipalRole::Admin), false)?;
    Ok(Json(
        state
            .db
            .list_admins()
            .map_err(ApiError::internal)?
            .into_iter()
            .map(|account| admin_account_response(&state, account))
            .collect(),
    ))
}

async fn admin_create_account(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<AdminAccountCreateRequest>,
) -> ApiResult<(StatusCode, Json<OneTimePasswordResponse>)> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let email = normalize_email(&body.email)
        .ok_or_else(|| ApiError::bad_request("administrator email is invalid"))?;
    let display_name = body.display_name.trim();
    if display_name.is_empty()
        || display_name.chars().count() > 80
        || display_name.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(
            "administrator display name must contain 1-80 printable characters",
        ));
    }
    let id = Uuid::new_v4().to_string();
    let temporary_password = auth::generated_password();
    let hash = auth::hash_password(&temporary_password).map_err(ApiError::internal)?;
    state
        .db
        .insert_admin(&id, &email, display_name, &hash, true)
        .map_err(ApiError::bad_request)?;
    state.cloudflare.wake();
    let account = state
        .db
        .admin_by_id(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::internal("new administrator was not persisted"))?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "admin.create",
            "success",
            &format!("administrator {email} created; Cloudflare Access synchronization queued"),
            None,
        )
        .map_err(ApiError::internal)?;
    Ok((
        StatusCode::CREATED,
        Json(OneTimePasswordResponse {
            account: admin_account_response(&state, account),
            temporary_password,
            shown_once: true,
        }),
    ))
}

async fn admin_update_account(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AdminAccountUpdateRequest>,
) -> ApiResult<Json<AdminAccountResponse>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    if id == principal.principal_id && !body.active {
        return Err(ApiError::conflict("you cannot deactivate your own account"));
    }
    state
        .db
        .set_admin_active(&id, body.active)
        .map_err(ApiError::conflict)?;
    state.cloudflare.wake();
    let account = state
        .db
        .admin_by_id(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("administrator not found"))?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "admin.status.update",
            "success",
            &format!("administrator {} active={}", account.email, account.active),
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(admin_account_response(&state, account)))
}

async fn admin_reset_password(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<OneTimePasswordResponse>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Admin), true)?;
    let temporary_password = auth::generated_password();
    let hash = auth::hash_password(&temporary_password).map_err(ApiError::internal)?;
    state
        .db
        .update_admin_password(&id, &hash, true, true)
        .map_err(ApiError::conflict)?;
    let account = state
        .db
        .admin_by_id(&id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("administrator not found"))?;
    state
        .db
        .audit(
            "admin",
            &principal.principal_id,
            None,
            "admin.password.reset",
            "success",
            &format!(
                "administrator {} password reset; prior sessions revoked",
                account.email
            ),
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(Json(OneTimePasswordResponse {
        account: admin_account_response(&state, account),
        temporary_password,
        shown_once: true,
    }))
}

fn admin_account_response(state: &ServerState, account: AdminAccount) -> AdminAccountResponse {
    let cloudflare_status = state.cloudflare.membership_status(account.active);
    AdminAccountResponse {
        account,
        cloudflare_status,
    }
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
    let presence = state.db.list_presence(id).map_err(ApiError::internal)?;
    let admin_connected = presence
        .iter()
        .any(|record| record.actor_kind == "admin" && record.desktop_connected);
    Ok(Json(FellowWorkspace {
        desktop_available: instance.runtime_state == RuntimeState::Running,
        readiness: state
            .db
            .ensure_readiness(id, instance.config.payload.kind == PayloadKind::File)
            .map_err(ApiError::internal)?,
        instance,
        policy,
        auto_stop,
        snapshots,
        undo,
        active_job,
        presence,
        admin_connected,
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
    Query(query): Query<DesktopQuery>,
) -> ApiResult<Json<Value>> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?.to_string();
    desktop_url(
        &state,
        &principal,
        &id,
        "rdp",
        query.clipboard.unwrap_or(false),
        false,
    )
    .await
    .map(Json)
}

async fn fellow_presence(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(body): Json<PresenceHeartbeat>,
) -> ApiResult<StatusCode> {
    let principal = require_principal(&state, &headers, Some(PrincipalRole::Fellow), true)?;
    let id = fellow_instance(&principal)?;
    heartbeat(&state, &principal, id, body.desktop_connected)?;
    Ok(StatusCode::NO_CONTENT)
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
    clipboard_requested: bool,
    local_surface: bool,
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
    let policy = state
        .db
        .ensure_policy(instance_id)
        .map_err(ApiError::internal)?;
    let clipboard_enabled = if principal.role == PrincipalRole::Fellow {
        clipboard_requested && policy.clipboard_allowed
    } else {
        clipboard_requested
    };
    let url = if protocol == "vnc" {
        state
            .guacamole
            .vnc_url(&session_name, &relay, local_surface)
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
            .rdp_url(
                &session_name,
                &relay,
                &username,
                &password,
                principal.role == PrincipalRole::Fellow,
                local_surface,
                clipboard_enabled,
            )
            .await;
        password.zeroize();
        result.map_err(ApiError::conflict)?
    } else {
        return Err(ApiError::bad_request("desktop protocol must be rdp or vnc"));
    };
    heartbeat(state, principal, instance_id, true)?;
    state
        .db
        .audit(
            principal.role.as_str(),
            &principal.principal_id,
            Some(instance_id),
            "desktop.launch",
            "success",
            &format!("{protocol}; clipboard={clipboard_enabled}"),
            None,
        )
        .map_err(ApiError::internal)?;
    Ok(
        json!({ "url": url, "expiresInSeconds": 60, "protocol": protocol, "clipboardEnabled": clipboard_enabled }),
    )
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

fn heartbeat(
    state: &ServerState,
    principal: &Principal,
    instance_id: &str,
    desktop_connected: bool,
) -> ApiResult<()> {
    let email = principal
        .identity_email
        .as_deref()
        .unwrap_or("local-administrator");
    let actor_kind = if principal.admin_override || principal.role == PrincipalRole::Admin {
        "admin"
    } else {
        "fellow"
    };
    state
        .db
        .heartbeat_presence(
            &principal.session_id,
            instance_id,
            actor_kind,
            email,
            desktop_connected,
        )
        .map_err(ApiError::internal)
}

fn require_presence_ack(
    state: &ServerState,
    instance_id: &str,
    acknowledged: bool,
) -> ApiResult<()> {
    let active = state
        .db
        .list_presence(instance_id)
        .map_err(ApiError::internal)?
        .into_iter()
        .filter(|record| record.actor_kind == "fellow")
        .collect::<Vec<_>>();
    if !active.is_empty() && !acknowledged {
        return Err(ApiError::conflict(format!(
            "a fellow currently has this workspace open ({}); acknowledge the active session before continuing",
            active
                .iter()
                .map(|record| record.email.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(())
}

fn reauthenticate_admin(
    state: &ServerState,
    principal: &Principal,
    password: &str,
) -> ApiResult<()> {
    let account = state
        .db
        .admin_by_id(&principal.principal_id)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthorized("administrator no longer exists"))?;
    let (_, hash, _) = state
        .db
        .admin_hash(&account.email)
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::unauthorized("administrator is inactive"))?;
    if !auth::verify_password_hash(password, &hash) {
        return Err(ApiError::unauthorized(
            "administrator password is incorrect",
        ));
    }
    Ok(())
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
    fn boolean_environment_defaults_are_applied() {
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
