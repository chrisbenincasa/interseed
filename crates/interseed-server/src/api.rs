use std::collections::{HashSet, VecDeque};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use futures_core::Stream;
use interseed_core::{
    ArchiveRetentionPolicy, BandwidthSchedule, ChunkRecord, EventLevel, FileTask, Item,
    ItemMetadata, ItemState, NewDiscoveredItem, NewFileTask, ProbeReport, Profile,
    QueueRuleActionKind, QueueRuleRecord, RemoteEntry, SchedulerStatus, TransferError,
    TransferEvent,
};
use interseed_postproc::{ToolAvailability, available_bytes, detect_tools, is_fuse_fs};
use interseed_source::{
    DiscoveredItem, FileExcludeFilter, QueueRule, QueueRuleEngine, RemoteFileSpec, RuleAction,
    RuleEvaluation, RuleMatcher,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

use crate::assets::serve_spa;
use crate::auth::{
    AuthMode, PublicAuthSettings, SESSION_COOKIE_NAME, auth_middleware, extract_session_cookie,
};
use crate::config::{
    GlobalSettings, build_ssh_hasher, build_transport, merge_redacted_secrets, redact_json_str,
};
use crate::pipeline::{DEFAULT_CHUNK_SIZE, SMALL_FILE_THRESHOLD};
use crate::scheduler_loop::{commit_item_as_is, retry_extract_item, run_profile_scan};
use crate::state::AppState;

// -----------------------------------------------------------------------------
// Error mapping
// -----------------------------------------------------------------------------

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: msg.into(),
        }
    }

    fn not_found(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: msg.into(),
        }
    }

    fn conflict(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: msg.into(),
        }
    }

    fn unauthorized(msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: msg.into(),
        }
    }
}

impl From<TransferError> for ApiError {
    fn from(err: TransferError) -> Self {
        let status = match &err {
            TransferError::NotFound(_) => StatusCode::NOT_FOUND,
            TransferError::AuthFailed(_) => StatusCode::UNAUTHORIZED,
            TransferError::Protocol(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            status,
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

// -----------------------------------------------------------------------------
// Router Construction
// -----------------------------------------------------------------------------

/// Build the full Axum application router with `/api/v1/*`, auth middleware,
/// optional dev CORS, and embedded React SPA fallback.
pub fn build_router(state: AppState, dev_cors: bool) -> Router {
    let api_routes = Router::new()
        // Auth
        .route("/auth/status", get(get_auth_status))
        .route("/auth/login", post(post_auth_login))
        .route("/auth/logout", post(post_auth_logout))
        // Status & Scheduler
        .route("/status", get(get_status))
        .route("/scheduler/pause", post(post_scheduler_pause))
        .route("/scheduler/resume", post(post_scheduler_resume))
        // Items
        .route("/items", get(get_items))
        .route("/items/{id}/chunks", get(get_item_chunks))
        .route("/items/{id}/queue", post(post_item_queue))
        .route("/items/{id}/pause", post(post_item_pause))
        .route("/items/{id}/resync", post(post_item_resync))
        .route("/items/{id}/retry-extract", post(post_item_retry_extract))
        .route("/items/{id}/commit-as-is", post(post_item_commit_as_is))
        .route("/items/{id}/local", delete(delete_item_local))
        // Profiles
        .route("/profiles", get(get_profiles).post(post_profile))
        .route("/profiles/{id}", put(put_profile).delete(delete_profile))
        .route("/profiles/{id}/test", post(post_profile_test))
        .route("/profiles/{id}/scan", post(post_profile_scan))
        .route("/profiles/{id}/browse", get(get_profile_browse))
        .route(
            "/profiles/{id}/browse/queue",
            post(post_profile_browse_queue),
        )
        // Queue Rules
        .route(
            "/profiles/{id}/rules",
            get(get_profile_rules).post(post_profile_rule),
        )
        .route(
            "/profiles/{id}/rules/{rule_id}",
            put(put_profile_rule).delete(delete_profile_rule),
        )
        .route(
            "/profiles/{id}/rules/reorder",
            post(post_profile_rules_reorder),
        )
        .route(
            "/profiles/{id}/rules/preview",
            post(post_profile_rules_preview),
        )
        // Settings & Audit History
        .route("/settings", get(get_settings).put(put_settings))
        .route("/settings/export", get(get_settings_export))
        .route("/settings/import", post(post_settings_import))
        .route("/events/history", get(get_events_history))
        // SSE Live Telemetry
        .route("/events", get(get_events_sse))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    let mut router = Router::new()
        .nest("/api/v1", api_routes)
        .fallback(serve_spa)
        .with_state(state)
        .layer(TraceLayer::new_for_http());

    if dev_cors {
        router = router.layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        );
    }

    router
}

// -----------------------------------------------------------------------------
// Auth Handlers
// -----------------------------------------------------------------------------

#[derive(Serialize)]
struct AuthStatusResponse {
    mode: AuthMode,
    authenticated: bool,
    username: Option<String>,
}

async fn get_auth_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Json<AuthStatusResponse> {
    let cfg = state.auth().config_snapshot();
    let authenticated = state.auth().is_request_authenticated(&headers, None);
    let username = if authenticated {
        Some(cfg.username)
    } else {
        None
    };
    Json(AuthStatusResponse {
        mode: cfg.mode,
        authenticated,
        username,
    })
}

#[derive(Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

async fn post_auth_login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> ApiResult<Response> {
    let token = state
        .auth()
        .login(&body.username, &body.password)
        .ok_or_else(|| ApiError::unauthorized("invalid username or password"))?;

    let cookie =
        format!("{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=604800");
    let mut resp = Json(serde_json::json!({
        "authenticated": true,
        "username": body.username
    }))
    .into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        cookie.parse().expect("valid set-cookie header"),
    );
    Ok(resp)
}

async fn post_auth_logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = extract_session_cookie(&headers) {
        state.auth().revoke_session(&token);
    }
    let clear = format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
    let mut resp = Json(serde_json::json!({ "authenticated": false })).into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        clear.parse().expect("valid clear cookie header"),
    );
    resp
}

// -----------------------------------------------------------------------------
// Status & Scheduler Handlers
// -----------------------------------------------------------------------------

#[derive(Serialize)]
struct PathDiskStatus {
    profile_id: String,
    profile_name: String,
    staging_dir: PathBuf,
    staging_available_bytes: Option<u64>,
    staging_is_fuse: bool,
    destination_dir: PathBuf,
    destination_available_bytes: Option<u64>,
    min_free_space_bytes: u64,
}

#[derive(Serialize)]
struct ItemCounts {
    discovered: usize,
    queued: usize,
    active: usize,
    committed: usize,
    ignored: usize,
    paused: usize,
    failed: usize,
}

#[derive(Serialize)]
struct StatusResponse {
    version: &'static str,
    throughput_bytes_per_sec: u64,
    active_streams: usize,
    max_global_streams: usize,
    effective_bandwidth_limit_bytes_per_sec: u64,
    active_bandwidth_schedule: Option<BandwidthSchedule>,
    scheduler_status: SchedulerStatus,
    tools: ToolAvailability,
    disks: Vec<PathDiskStatus>,
    fuse_warnings: Vec<String>,
    item_counts: ItemCounts,
}

async fn get_status(State(state): State<AppState>) -> ApiResult<Json<StatusResponse>> {
    let budget = state.stream_budget();
    let max_streams = budget.max_global_streams();
    let active_streams = max_streams.saturating_sub(budget.available_global_permits());
    let now = Utc::now();
    let limiter = state.bandwidth_limiter();
    let effective_limit = limiter.effective_limit_at(now);
    let active_schedule = limiter.active_schedule_at(now);

    let profiles = state.store().list_profiles().await?;
    let mut disks = Vec::with_capacity(profiles.len());
    let mut fuse_warnings = Vec::new();

    for p in &profiles {
        let staging_avail = probe_available_bytes(&p.staging_dir);
        let dest_avail = probe_available_bytes(&p.destination_dir);
        let staging_fuse = p.staging_dir.exists() && is_fuse_fs(&p.staging_dir).unwrap_or(false);
        if staging_fuse {
            fuse_warnings.push(format!(
                "Profile '{}': staging_dir ({}) is on a FUSE mount (e.g. mergerfs); use a native disk for staging.",
                p.name,
                p.staging_dir.display()
            ));
        }
        disks.push(PathDiskStatus {
            profile_id: p.id.clone(),
            profile_name: p.name.clone(),
            staging_dir: p.staging_dir.clone(),
            staging_available_bytes: staging_avail,
            staging_is_fuse: staging_fuse,
            destination_dir: p.destination_dir.clone(),
            destination_available_bytes: dest_avail,
            min_free_space_bytes: p.min_free_space_bytes,
        });
    }

    let items = state.store().list_items(None, None).await?;
    let mut counts = ItemCounts {
        discovered: 0,
        queued: 0,
        active: 0,
        committed: 0,
        ignored: 0,
        paused: 0,
        failed: 0,
    };
    for it in items {
        match it.state {
            ItemState::Discovered => counts.discovered += 1,
            ItemState::Queued => counts.queued += 1,
            ItemState::Downloading
            | ItemState::Verifying
            | ItemState::Extracting
            | ItemState::Committing => counts.active += 1,
            ItemState::Committed => counts.committed += 1,
            ItemState::Ignored => counts.ignored += 1,
            ItemState::Paused => counts.paused += 1,
            ItemState::Failed => counts.failed += 1,
        }
    }

    Ok(Json(StatusResponse {
        version: env!("CARGO_PKG_VERSION"),
        throughput_bytes_per_sec: state.telemetry().throughput_bytes_per_sec(),
        active_streams,
        max_global_streams: max_streams,
        effective_bandwidth_limit_bytes_per_sec: effective_limit,
        active_bandwidth_schedule: active_schedule,
        scheduler_status: state.scheduler_status(),
        tools: detect_tools(),
        disks,
        fuse_warnings,
        item_counts: counts,
    }))
}

fn probe_available_bytes(path: &Path) -> Option<u64> {
    if path.exists() {
        return available_bytes(path).ok();
    }
    path.parent()
        .filter(|p| p.exists())
        .and_then(|p| available_bytes(p).ok())
}

async fn post_scheduler_pause(State(state): State<AppState>) -> Json<Value> {
    state.set_scheduler_status(SchedulerStatus::PausedManual);
    Json(serde_json::json!({ "scheduler_status": state.scheduler_status() }))
}

async fn post_scheduler_resume(State(state): State<AppState>) -> Json<Value> {
    state.set_scheduler_status(SchedulerStatus::Running);
    state.trigger_scheduler();
    Json(serde_json::json!({ "scheduler_status": state.scheduler_status() }))
}

// -----------------------------------------------------------------------------
// Item Handlers
// -----------------------------------------------------------------------------

#[derive(Deserialize)]
struct ListItemsQuery {
    profile_id: Option<String>,
    state: Option<String>,
}

async fn get_items(
    State(state): State<AppState>,
    Query(query): Query<ListItemsQuery>,
) -> ApiResult<Json<Vec<Item>>> {
    let parsed_state = query
        .state
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "all")
        .map(ItemState::parse)
        .transpose()?;

    let items = state
        .store()
        .list_items(query.profile_id.as_deref(), parsed_state)
        .await?;
    Ok(Json(items))
}

#[derive(Serialize)]
struct FileTaskChunksDto {
    file_task: FileTask,
    chunks: Vec<ChunkRecord>,
}

#[derive(Serialize)]
struct ItemChunksResponse {
    item_id: String,
    files: Vec<FileTaskChunksDto>,
}

async fn get_item_chunks(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<ItemChunksResponse>> {
    let _item = state
        .store()
        .get_item(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("item {id} not found")))?;

    let tasks = state.store().list_file_tasks(&id).await?;
    let mut files = Vec::with_capacity(tasks.len());
    for task in tasks {
        let chunks = state.store().list_chunks(&task.id).await?;
        files.push(FileTaskChunksDto {
            file_task: task,
            chunks,
        });
    }

    Ok(Json(ItemChunksResponse { item_id: id, files }))
}

#[derive(Deserialize, Default)]
struct QueueItemRequest {
    priority: Option<i32>,
}

async fn post_item_queue(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<QueueItemRequest>>,
) -> ApiResult<Json<Item>> {
    if let Some(Json(req)) = body
        && let Some(prio) = req.priority
    {
        state.store().update_item_priority(&id, prio).await?;
    }
    let item = state
        .store()
        .transition_item_state(&id, ItemState::Queued, None)
        .await?;
    state.trigger_scheduler();
    Ok(Json(item))
}

async fn post_item_pause(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<Item>> {
    let item = state
        .store()
        .transition_item_state(&id, ItemState::Paused, None)
        .await?;
    Ok(Json(item))
}

async fn post_item_resync(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<Item>> {
    let existing = state
        .store()
        .get_item(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("item {id} not found")))?;

    if let Some(profile) = state.store().get_profile(&existing.profile_id).await? {
        let stage_dir = profile.staging_dir.join(&existing.id);
        if stage_dir.exists() {
            let _ = std::fs::remove_dir_all(&stage_dir);
        }
    }

    let item = state.store().force_resync_item(&id).await?;
    state.trigger_scheduler();
    Ok(Json(item))
}

async fn post_item_retry_extract(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<Item>> {
    let item = state
        .store()
        .get_item(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("item {id} not found")))?;
    let profile = state
        .store()
        .get_profile(&item.profile_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {} not found", item.profile_id)))?;

    let committed = retry_extract_item(state.store(), &profile, &item).await?;
    Ok(Json(committed))
}

async fn post_item_commit_as_is(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<Item>> {
    let item = state
        .store()
        .get_item(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("item {id} not found")))?;
    let profile = state
        .store()
        .get_profile(&item.profile_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {} not found", item.profile_id)))?;

    let committed = commit_item_as_is(state.store(), &profile, &item).await?;
    Ok(Json(committed))
}

#[derive(Serialize)]
struct DeleteLocalResponse {
    item_id: String,
    removed_paths: Vec<PathBuf>,
}

async fn delete_item_local(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<DeleteLocalResponse>> {
    let item = state
        .store()
        .get_item(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("item {id} not found")))?;
    let profile = state
        .store()
        .get_profile(&item.profile_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {} not found", item.profile_id)))?;

    let mut removed = Vec::new();
    let stage_dir = profile.staging_dir.join(&item.id);
    if stage_dir.exists() {
        std::fs::remove_dir_all(&stage_dir)
            .map_err(|e| TransferError::LocalIo(format!("remove staging dir: {e}")))?;
        removed.push(stage_dir);
    }

    let dest_root = item
        .destination_override
        .as_deref()
        .unwrap_or(profile.destination_dir.as_path());
    let dest_target = dest_root.join(&item.name);
    if dest_target.exists() {
        if dest_target.is_dir() {
            std::fs::remove_dir_all(&dest_target)
                .map_err(|e| TransferError::LocalIo(format!("remove destination dir: {e}")))?;
        } else {
            std::fs::remove_file(&dest_target)
                .map_err(|e| TransferError::LocalIo(format!("remove destination file: {e}")))?;
        }
        removed.push(dest_target);
    }

    let _ = state
        .store()
        .record_event(
            Some(&profile.id),
            Some(&item.id),
            None,
            EventLevel::Info,
            "local_files_deleted",
            &format!(
                "Deleted {} local path(s) for '{}'",
                removed.len(),
                item.name
            ),
            None,
        )
        .await;

    Ok(Json(DeleteLocalResponse {
        item_id: id,
        removed_paths: removed,
    }))
}

// -----------------------------------------------------------------------------
// Profile Handlers (with strict credential redaction)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct RedactedProfileDto {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub source_config: Value,
    pub transport_config: Value,
    pub verifier_config: Value,
    pub staging_dir: PathBuf,
    pub destination_dir: PathBuf,
    pub archive_policy: ArchiveRetentionPolicy,
    pub auto_extract: bool,
    pub file_excludes: Vec<String>,
    pub max_streams_per_file: Option<u32>,
    pub chunk_size_bytes: Option<u64>,
    pub min_free_space_bytes: u64,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
}

impl From<&Profile> for RedactedProfileDto {
    fn from(p: &Profile) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            enabled: p.enabled,
            source_config: redact_json_str(&p.source_config_json),
            transport_config: redact_json_str(&p.transport_config_json),
            verifier_config: redact_json_str(&p.verifier_config_json),
            staging_dir: p.staging_dir.clone(),
            destination_dir: p.destination_dir.clone(),
            archive_policy: p.archive_policy,
            auto_extract: p.auto_extract,
            file_excludes: p.file_excludes.clone(),
            max_streams_per_file: p.max_streams_per_file,
            chunk_size_bytes: p.chunk_size_bytes,
            min_free_space_bytes: p.min_free_space_bytes,
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

#[derive(Debug, Deserialize)]
struct UpsertProfileRequest {
    name: String,
    #[serde(default = "default_true")]
    enabled: bool,
    source_config: Value,
    transport_config: Value,
    verifier_config: Value,
    staging_dir: PathBuf,
    destination_dir: PathBuf,
    #[serde(default)]
    archive_policy: ArchiveRetentionPolicy,
    #[serde(default = "default_true")]
    auto_extract: bool,
    #[serde(default)]
    file_excludes: Vec<String>,
    #[serde(default)]
    max_streams_per_file: Option<u32>,
    #[serde(default)]
    chunk_size_bytes: Option<u64>,
    #[serde(default = "default_min_free_space")]
    min_free_space_bytes: u64,
}

fn default_true() -> bool {
    true
}

fn default_min_free_space() -> u64 {
    10 * 1024 * 1024 * 1024
}

async fn get_profiles(State(state): State<AppState>) -> ApiResult<Json<Vec<RedactedProfileDto>>> {
    let profiles = state.store().list_profiles().await?;
    Ok(Json(
        profiles.iter().map(RedactedProfileDto::from).collect(),
    ))
}

async fn post_profile(
    State(state): State<AppState>,
    Json(req): Json<UpsertProfileRequest>,
) -> ApiResult<(StatusCode, Json<RedactedProfileDto>)> {
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request("profile name cannot be empty"));
    }

    let now = Utc::now();
    let profile = Profile {
        id: Uuid::new_v4().to_string(),
        name: req.name.trim().to_string(),
        enabled: req.enabled,
        source_config_json: serde_json::to_string(&req.source_config)
            .map_err(|e| ApiError::bad_request(format!("invalid source_config: {e}")))?,
        transport_config_json: serde_json::to_string(&req.transport_config)
            .map_err(|e| ApiError::bad_request(format!("invalid transport_config: {e}")))?,
        verifier_config_json: serde_json::to_string(&req.verifier_config)
            .map_err(|e| ApiError::bad_request(format!("invalid verifier_config: {e}")))?,
        staging_dir: req.staging_dir,
        destination_dir: req.destination_dir,
        archive_policy: req.archive_policy,
        auto_extract: req.auto_extract,
        file_excludes: req.file_excludes,
        max_streams_per_file: req.max_streams_per_file,
        chunk_size_bytes: req.chunk_size_bytes,
        min_free_space_bytes: req.min_free_space_bytes,
        created_at: now,
        updated_at: now,
    };

    state.store().create_profile(&profile).await.map_err(|e| {
        if e.to_string().contains("UNIQUE constraint") {
            ApiError::conflict(format!("profile '{}' already exists", profile.name))
        } else {
            ApiError::from(e)
        }
    })?;

    Ok((
        StatusCode::CREATED,
        Json(RedactedProfileDto::from(&profile)),
    ))
}

async fn put_profile(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpsertProfileRequest>,
) -> ApiResult<Json<RedactedProfileDto>> {
    let existing = state
        .store()
        .get_profile(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {id} not found")))?;

    let existing_source: Value =
        serde_json::from_str(&existing.source_config_json).unwrap_or(Value::Null);
    let existing_transport: Value =
        serde_json::from_str(&existing.transport_config_json).unwrap_or(Value::Null);
    let existing_verifier: Value =
        serde_json::from_str(&existing.verifier_config_json).unwrap_or(Value::Null);

    let merged_source = merge_redacted_secrets(&existing_source, &req.source_config);
    let merged_transport = merge_redacted_secrets(&existing_transport, &req.transport_config);
    let merged_verifier = merge_redacted_secrets(&existing_verifier, &req.verifier_config);

    let updated = Profile {
        id: existing.id,
        name: req.name.trim().to_string(),
        enabled: req.enabled,
        source_config_json: serde_json::to_string(&merged_source)
            .map_err(|e| ApiError::bad_request(format!("invalid source_config: {e}")))?,
        transport_config_json: serde_json::to_string(&merged_transport)
            .map_err(|e| ApiError::bad_request(format!("invalid transport_config: {e}")))?,
        verifier_config_json: serde_json::to_string(&merged_verifier)
            .map_err(|e| ApiError::bad_request(format!("invalid verifier_config: {e}")))?,
        staging_dir: req.staging_dir,
        destination_dir: req.destination_dir,
        archive_policy: req.archive_policy,
        auto_extract: req.auto_extract,
        file_excludes: req.file_excludes,
        max_streams_per_file: req.max_streams_per_file,
        chunk_size_bytes: req.chunk_size_bytes,
        min_free_space_bytes: req.min_free_space_bytes,
        created_at: existing.created_at,
        updated_at: Utc::now(),
    };

    state.store().update_profile(&updated).await?;

    // If the profile's discovery kind or watched remote_root changed, prune stale
    // unacted (`discovered` / `ignored`) items while preserving queued, active,
    // paused, failed, and committed history.
    let source_scope = |v: &Value| -> (String, String) {
        let kind = v
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let root = v
            .get("remote_root")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .trim_matches('/')
            .to_string();
        (kind, root)
    };
    if source_scope(&existing_source) != source_scope(&merged_source) {
        let pruned = state
            .store()
            .prune_unacted_items_for_profile(&updated.id)
            .await?;
        if pruned > 0 {
            tracing::info!(
                profile = %updated.name,
                pruned,
                "pruned stale discovered/ignored items after source root change"
            );
        }
    }

    Ok(Json(RedactedProfileDto::from(&updated)))
}

async fn delete_profile(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let deleted = state.store().delete_profile(&id).await?;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(format!("profile {id} not found")))
    }
}

#[derive(Serialize)]
struct ProfileTestResponse {
    profile_id: String,
    transport_ok: bool,
    probe: Option<ProbeReport>,
    transport_error: Option<String>,
    ssh_hasher_detected: Option<String>,
    ssh_hasher_error: Option<String>,
    staging_is_fuse: bool,
    staging_available_bytes: Option<u64>,
    destination_available_bytes: Option<u64>,
}

#[derive(Deserialize, Default)]
struct ProfileTestRequest {
    sample_path: Option<String>,
}

async fn post_profile_test(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<ProfileTestRequest>>,
) -> ApiResult<Json<ProfileTestResponse>> {
    let profile = state
        .store()
        .get_profile(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {id} not found")))?;

    let sample_path = body.and_then(|Json(r)| r.sample_path);

    let (transport_ok, probe, transport_error) = match build_transport(&profile) {
        Ok(transport) => match transport.probe(sample_path.as_deref()).await {
            Ok(report) => (true, Some(report), None),
            Err(err) => (false, None, Some(err.to_string())),
        },
        Err(err) => (false, None, Some(err.to_string())),
    };

    let (ssh_hasher_detected, ssh_hasher_error) = match build_ssh_hasher(&profile) {
        Ok(Some(hasher)) => match hasher.detect_algorithm().await {
            Ok(algo) => (Some(algo.as_str().to_string()), None),
            Err(err) => (None, Some(err.to_string())),
        },
        Ok(None) => (None, None),
        Err(err) => (None, Some(err.to_string())),
    };

    let staging_is_fuse =
        profile.staging_dir.exists() && is_fuse_fs(&profile.staging_dir).unwrap_or(false);

    Ok(Json(ProfileTestResponse {
        profile_id: id,
        transport_ok,
        probe,
        transport_error,
        ssh_hasher_detected,
        ssh_hasher_error,
        staging_is_fuse,
        staging_available_bytes: probe_available_bytes(&profile.staging_dir),
        destination_available_bytes: probe_available_bytes(&profile.destination_dir),
    }))
}

#[derive(Serialize)]
struct ScanResponse {
    discovered_new: usize,
    auto_queued: usize,
    ignored: usize,
}

async fn post_profile_scan(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Json<ScanResponse>> {
    let profile = state
        .store()
        .get_profile(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {id} not found")))?;

    let summary = run_profile_scan(&state, &profile).await?;
    Ok(Json(ScanResponse {
        discovered_new: summary.discovered_new,
        auto_queued: summary.auto_queued,
        ignored: summary.ignored,
    }))
}

#[derive(Deserialize, Default)]
struct BrowseQuery {
    path: Option<String>,
}

#[derive(Serialize)]
struct ProfileBrowseResponse {
    profile_id: String,
    path: String,
    entries: Vec<RemoteEntry>,
}

async fn get_profile_browse(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<BrowseQuery>,
) -> ApiResult<Json<ProfileBrowseResponse>> {
    let profile = state
        .store()
        .get_profile(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {id} not found")))?;

    let transport = build_transport(&profile)?;
    let norm_path = query
        .path
        .unwrap_or_default()
        .trim()
        .trim_matches('/')
        .to_string();

    let mut entries = transport.list_dir(&norm_path).await?;
    entries.retain(|e| {
        let ep = e.path.trim_matches('/');
        !ep.is_empty() && ep != norm_path
    });
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
    });

    Ok(Json(ProfileBrowseResponse {
        profile_id: id,
        path: norm_path,
        entries,
    }))
}

#[derive(Deserialize)]
struct BrowseQueueRequest {
    path: String,
    #[serde(default)]
    is_dir: bool,
}

async fn post_profile_browse_queue(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<BrowseQueueRequest>,
) -> ApiResult<Json<Item>> {
    let profile = state
        .store()
        .get_profile(&id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {id} not found")))?;

    let norm_path = req.path.trim().trim_matches('/').to_string();
    if norm_path.is_empty() {
        return Err(ApiError::bad_request("cannot queue empty remote path"));
    }

    let transport = build_transport(&profile)?;
    let name = norm_path
        .rsplit('/')
        .next()
        .unwrap_or(&norm_path)
        .to_string();

    let mut raw_files = Vec::new();
    let mut latest_mtime = None;

    if req.is_dir {
        let prefix = format!("{norm_path}/");
        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        queue.push_back(norm_path.clone());
        visited.insert(norm_path.clone());

        while let Some(dir) = queue.pop_front() {
            let entries = match transport.list_dir(&dir).await {
                Ok(e) => e,
                Err(err) => {
                    tracing::warn!(dir = %dir, error = %err, "skipping unreadable dir while queuing browsed folder");
                    continue;
                }
            };
            for entry in entries {
                let ep = entry.path.trim_matches('/').to_string();
                if ep.is_empty() || ep == dir {
                    continue;
                }
                if entry.is_dir {
                    if visited.insert(ep.clone()) {
                        queue.push_back(ep);
                    }
                } else {
                    let rel = ep
                        .strip_prefix(&prefix)
                        .unwrap_or_else(|| ep.rsplit('/').next().unwrap_or(&ep))
                        .to_string();
                    if let Some(mt) = entry.modified_at {
                        latest_mtime = Some(match latest_mtime {
                            Some(prev) => std::cmp::max(prev, mt),
                            None => mt,
                        });
                    }
                    raw_files.push(RemoteFileSpec {
                        relative_path: rel,
                        remote_path: ep,
                        size: entry.size,
                        modified_at: entry.modified_at,
                        etag: entry.etag,
                    });
                }
            }
        }
        raw_files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    } else {
        let st = transport.stat(&norm_path).await?;
        latest_mtime = st.modified_at;
        raw_files.push(RemoteFileSpec {
            relative_path: name.clone(),
            remote_path: norm_path.clone(),
            size: st.size,
            modified_at: st.modified_at,
            etag: st.etag,
        });
    }

    let exclude_filter = FileExcludeFilter::new(&profile.file_excludes)?;
    let filtered_files = exclude_filter.filter_files(&raw_files);
    let total_size: u64 = filtered_files.iter().map(|f| f.size).sum();

    let (item, inserted) = state
        .store()
        .upsert_discovered_item(&NewDiscoveredItem {
            profile_id: profile.id.clone(),
            external_id: norm_path.clone(),
            name,
            remote_root: norm_path,
            total_size,
            metadata: ItemMetadata {
                remote_mtime: latest_mtime,
                ..Default::default()
            },
        })
        .await?;

    if inserted {
        let default_chunk_size = profile.chunk_size_bytes.unwrap_or(DEFAULT_CHUNK_SIZE);
        let new_tasks: Vec<NewFileTask> = filtered_files
            .iter()
            .map(|f| {
                let chunk_size = if f.size <= SMALL_FILE_THRESHOLD {
                    f.size.max(1)
                } else {
                    default_chunk_size
                };
                NewFileTask {
                    relative_path: f.relative_path.clone(),
                    remote_path: f.remote_path.clone(),
                    size: f.size,
                    remote_mtime: f.modified_at,
                    remote_etag: f.etag.clone(),
                    chunk_size,
                }
            })
            .collect();
        state
            .store()
            .create_file_tasks(&item.id, &new_tasks)
            .await?;
    }

    state
        .store()
        .transition_item_state(&item.id, ItemState::Queued, None)
        .await?;
    state.trigger_scheduler();

    let updated = state
        .store()
        .get_item(&item.id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("item {} not found", item.id)))?;

    Ok(Json(updated))
}

// -----------------------------------------------------------------------------
// Queue Rule Handlers & Preview
// -----------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
struct QueueRuleDto {
    id: String,
    profile_id: String,
    position: i32,
    name: String,
    matcher: RuleMatcher,
    action: QueueRuleActionKind,
    priority: i32,
    destination_override: Option<PathBuf>,
    auto_extract: Option<bool>,
    enabled: bool,
}

impl QueueRuleDto {
    fn from_record(r: &QueueRuleRecord) -> Self {
        let matcher: RuleMatcher = serde_json::from_str(&r.matchers_json).unwrap_or_default();
        Self {
            id: r.id.clone(),
            profile_id: r.profile_id.clone(),
            position: r.position,
            name: r.name.clone(),
            matcher,
            action: r.action,
            priority: r.priority,
            destination_override: r.destination_override.clone(),
            auto_extract: r.auto_extract,
            enabled: r.enabled,
        }
    }
}

#[derive(Debug, Deserialize)]
struct UpsertRuleRequest {
    name: String,
    #[serde(default)]
    position: Option<i32>,
    #[serde(default)]
    matcher: RuleMatcher,
    action: QueueRuleActionKind,
    #[serde(default)]
    priority: i32,
    #[serde(default)]
    destination_override: Option<PathBuf>,
    #[serde(default)]
    auto_extract: Option<bool>,
    #[serde(default = "default_true")]
    enabled: bool,
}

async fn get_profile_rules(
    State(state): State<AppState>,
    AxumPath(profile_id): AxumPath<String>,
) -> ApiResult<Json<Vec<QueueRuleDto>>> {
    let rules = state.store().list_queue_rules(&profile_id).await?;
    Ok(Json(rules.iter().map(QueueRuleDto::from_record).collect()))
}

async fn post_profile_rule(
    State(state): State<AppState>,
    AxumPath(profile_id): AxumPath<String>,
    Json(req): Json<UpsertRuleRequest>,
) -> ApiResult<(StatusCode, Json<QueueRuleDto>)> {
    let _profile = state
        .store()
        .get_profile(&profile_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("profile {profile_id} not found")))?;

    // Validate matcher globs/regexes up front
    validate_rule_matcher(&req.name, &req.matcher, req.action)?;

    let existing = state.store().list_queue_rules(&profile_id).await?;
    let next_pos = req
        .position
        .unwrap_or_else(|| existing.iter().map(|r| r.position + 1).max().unwrap_or(0));

    let now = Utc::now();
    let record = QueueRuleRecord {
        id: Uuid::new_v4().to_string(),
        profile_id,
        position: next_pos,
        name: req.name.trim().to_string(),
        matchers_json: serde_json::to_string(&req.matcher)
            .map_err(|e| ApiError::bad_request(format!("serialize matcher: {e}")))?,
        action: req.action,
        priority: req.priority,
        destination_override: req.destination_override,
        auto_extract: req.auto_extract,
        enabled: req.enabled,
        created_at: now,
        updated_at: now,
    };

    state.store().upsert_queue_rule(&record).await?;
    Ok((
        StatusCode::CREATED,
        Json(QueueRuleDto::from_record(&record)),
    ))
}

async fn put_profile_rule(
    State(state): State<AppState>,
    AxumPath((profile_id, rule_id)): AxumPath<(String, String)>,
    Json(req): Json<UpsertRuleRequest>,
) -> ApiResult<Json<QueueRuleDto>> {
    let existing = state
        .store()
        .get_queue_rule(&rule_id)
        .await?
        .filter(|r| r.profile_id == profile_id)
        .ok_or_else(|| ApiError::not_found(format!("rule {rule_id} not found")))?;

    validate_rule_matcher(&req.name, &req.matcher, req.action)?;

    let updated = QueueRuleRecord {
        id: existing.id,
        profile_id: existing.profile_id,
        position: req.position.unwrap_or(existing.position),
        name: req.name.trim().to_string(),
        matchers_json: serde_json::to_string(&req.matcher)
            .map_err(|e| ApiError::bad_request(format!("serialize matcher: {e}")))?,
        action: req.action,
        priority: req.priority,
        destination_override: req.destination_override,
        auto_extract: req.auto_extract,
        enabled: req.enabled,
        created_at: existing.created_at,
        updated_at: Utc::now(),
    };

    state.store().upsert_queue_rule(&updated).await?;
    Ok(Json(QueueRuleDto::from_record(&updated)))
}

async fn delete_profile_rule(
    State(state): State<AppState>,
    AxumPath((profile_id, rule_id)): AxumPath<(String, String)>,
) -> ApiResult<StatusCode> {
    let existing = state
        .store()
        .get_queue_rule(&rule_id)
        .await?
        .filter(|r| r.profile_id == profile_id);
    if existing.is_none() {
        return Err(ApiError::not_found(format!("rule {rule_id} not found")));
    }
    state.store().delete_queue_rule(&rule_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ReorderRulesRequest {
    rule_ids: Vec<String>,
}

async fn post_profile_rules_reorder(
    State(state): State<AppState>,
    AxumPath(profile_id): AxumPath<String>,
    Json(req): Json<ReorderRulesRequest>,
) -> ApiResult<Json<Vec<QueueRuleDto>>> {
    let existing = state.store().list_queue_rules(&profile_id).await?;
    let now = Utc::now();
    for (idx, rule_id) in req.rule_ids.iter().enumerate() {
        if let Some(mut rec) = existing.iter().find(|r| &r.id == rule_id).cloned() {
            rec.position = idx as i32;
            rec.updated_at = now;
            state.store().upsert_queue_rule(&rec).await?;
        }
    }
    let updated = state.store().list_queue_rules(&profile_id).await?;
    Ok(Json(
        updated.iter().map(QueueRuleDto::from_record).collect(),
    ))
}

#[derive(Deserialize, Default)]
struct PreviewRulesRequest {
    /// Optional draft rules to evaluate instead of persisted rules.
    #[serde(default)]
    rules: Option<Vec<QueueRule>>,
    /// Optional fallback action override.
    #[serde(default)]
    default_action: Option<RuleAction>,
}

async fn post_profile_rules_preview(
    State(state): State<AppState>,
    AxumPath(profile_id): AxumPath<String>,
    body: Option<Json<PreviewRulesRequest>>,
) -> ApiResult<Json<Vec<RuleEvaluation>>> {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let default_action = req
        .default_action
        .unwrap_or_else(|| state.global_settings().default_rule_action);

    let engine = match req.rules {
        Some(draft_rules) => QueueRuleEngine::new(draft_rules, default_action)?,
        None => {
            let records = state.store().list_queue_rules(&profile_id).await?;
            QueueRuleEngine::from_records(&records, default_action)?
        }
    };

    let items = state.store().list_items(Some(&profile_id), None).await?;
    let discovered: Vec<DiscoveredItem> = items
        .into_iter()
        .map(|it| DiscoveredItem {
            external_id: it.external_id,
            name: it.name,
            remote_root: it.remote_root,
            total_size: it.total_size,
            files: Vec::new(),
            metadata: it.metadata,
        })
        .collect();

    Ok(Json(engine.preview(&discovered)))
}

fn validate_rule_matcher(
    name: &str,
    matcher: &RuleMatcher,
    action: QueueRuleActionKind,
) -> ApiResult<()> {
    let rule = QueueRule {
        id: "validate".into(),
        name: name.into(),
        matcher: matcher.clone(),
        action: match action {
            QueueRuleActionKind::AutoQueue => RuleAction::AutoQueue {
                priority: 0,
                destination_override: None,
                auto_extract: None,
            },
            QueueRuleActionKind::Ignore => RuleAction::Ignore,
            QueueRuleActionKind::Manual => RuleAction::Manual,
        },
        enabled: true,
    };
    QueueRuleEngine::new(vec![rule], RuleAction::Manual)?;
    Ok(())
}

// -----------------------------------------------------------------------------
// Settings, Export/Import & Audit History
// -----------------------------------------------------------------------------

#[derive(Serialize)]
struct SettingsResponse {
    global: GlobalSettings,
    bandwidth_schedules: Vec<BandwidthSchedule>,
    auth: PublicAuthSettings,
}

#[derive(Deserialize)]
struct UpdateAuthRequest {
    mode: AuthMode,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    new_password: Option<String>,
    #[serde(default)]
    rotate_api_key: bool,
}

#[derive(Deserialize)]
struct UpdateSettingsRequest {
    #[serde(default)]
    global: Option<GlobalSettings>,
    #[serde(default)]
    bandwidth_schedules: Option<Vec<BandwidthSchedule>>,
    #[serde(default)]
    auth: Option<UpdateAuthRequest>,
}

async fn get_settings(State(state): State<AppState>) -> ApiResult<Json<SettingsResponse>> {
    let schedules = state.store().list_bandwidth_schedules().await?;
    Ok(Json(SettingsResponse {
        global: state.global_settings(),
        bandwidth_schedules: schedules,
        auth: state.auth().public_settings(),
    }))
}

async fn put_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> ApiResult<Json<SettingsResponse>> {
    if let Some(global) = req.global {
        state.update_global_settings(global).await?;
    }

    if let Some(schedules) = req.bandwidth_schedules {
        let existing = state.store().list_bandwidth_schedules().await?;
        let incoming_ids: std::collections::HashSet<&str> =
            schedules.iter().map(|s| s.id.as_str()).collect();
        for old in existing {
            if !incoming_ids.contains(old.id.as_str()) {
                state.store().delete_bandwidth_schedule(&old.id).await?;
            }
        }
        for mut sched in schedules {
            if sched.id.trim().is_empty() {
                sched.id = Uuid::new_v4().to_string();
            }
            state.store().upsert_bandwidth_schedule(&sched).await?;
        }
        state.reload_bandwidth_schedules().await?;
    }

    if let Some(auth_req) = req.auth {
        state
            .auth()
            .update_config(
                state.store(),
                auth_req.mode,
                auth_req.username,
                auth_req.new_password,
                auth_req.rotate_api_key,
            )
            .await?;
    }

    get_settings(State(state)).await
}

#[derive(Serialize, Deserialize)]
struct ConfigBackup {
    version: u32,
    exported_at: chrono::DateTime<Utc>,
    global: GlobalSettings,
    bandwidth_schedules: Vec<BandwidthSchedule>,
    profiles: Vec<ExportedProfile>,
}

#[derive(Serialize, Deserialize)]
struct ExportedProfile {
    name: String,
    enabled: bool,
    source_config: Value,
    transport_config: Value,
    verifier_config: Value,
    staging_dir: PathBuf,
    destination_dir: PathBuf,
    archive_policy: ArchiveRetentionPolicy,
    auto_extract: bool,
    file_excludes: Vec<String>,
    max_streams_per_file: Option<u32>,
    chunk_size_bytes: Option<u64>,
    min_free_space_bytes: u64,
    rules: Vec<QueueRuleDto>,
}

async fn get_settings_export(State(state): State<AppState>) -> ApiResult<Json<ConfigBackup>> {
    let profiles = state.store().list_profiles().await?;
    let mut exported_profiles = Vec::with_capacity(profiles.len());
    for p in &profiles {
        let rules = state.store().list_queue_rules(&p.id).await?;
        exported_profiles.push(ExportedProfile {
            name: p.name.clone(),
            enabled: p.enabled,
            // Never export plaintext secrets in backup JSON
            source_config: redact_json_str(&p.source_config_json),
            transport_config: redact_json_str(&p.transport_config_json),
            verifier_config: redact_json_str(&p.verifier_config_json),
            staging_dir: p.staging_dir.clone(),
            destination_dir: p.destination_dir.clone(),
            archive_policy: p.archive_policy,
            auto_extract: p.auto_extract,
            file_excludes: p.file_excludes.clone(),
            max_streams_per_file: p.max_streams_per_file,
            chunk_size_bytes: p.chunk_size_bytes,
            min_free_space_bytes: p.min_free_space_bytes,
            rules: rules.iter().map(QueueRuleDto::from_record).collect(),
        });
    }

    Ok(Json(ConfigBackup {
        version: 1,
        exported_at: Utc::now(),
        global: state.global_settings(),
        bandwidth_schedules: state.store().list_bandwidth_schedules().await?,
        profiles: exported_profiles,
    }))
}

async fn post_settings_import(
    State(state): State<AppState>,
    Json(backup): Json<ConfigBackup>,
) -> ApiResult<Json<Value>> {
    state.update_global_settings(backup.global).await?;
    for sched in backup.bandwidth_schedules {
        state.store().upsert_bandwidth_schedule(&sched).await?;
    }
    state.reload_bandwidth_schedules().await?;

    let existing_profiles = state.store().list_profiles().await?;
    let mut imported_profiles = 0usize;

    for ep in backup.profiles {
        let now = Utc::now();
        if existing_profiles.iter().any(|p| p.name == ep.name) {
            continue;
        }
        let pid = Uuid::new_v4().to_string();
        let profile = Profile {
            id: pid.clone(),
            name: ep.name,
            enabled: ep.enabled,
            source_config_json: serde_json::to_string(&ep.source_config)
                .map_err(|e| ApiError::bad_request(format!("invalid source_config: {e}")))?,
            transport_config_json: serde_json::to_string(&ep.transport_config)
                .map_err(|e| ApiError::bad_request(format!("invalid transport_config: {e}")))?,
            verifier_config_json: serde_json::to_string(&ep.verifier_config)
                .map_err(|e| ApiError::bad_request(format!("invalid verifier_config: {e}")))?,
            staging_dir: ep.staging_dir,
            destination_dir: ep.destination_dir,
            archive_policy: ep.archive_policy,
            auto_extract: ep.auto_extract,
            file_excludes: ep.file_excludes,
            max_streams_per_file: ep.max_streams_per_file,
            chunk_size_bytes: ep.chunk_size_bytes,
            min_free_space_bytes: ep.min_free_space_bytes,
            created_at: now,
            updated_at: now,
        };
        state.store().create_profile(&profile).await?;
        for r in ep.rules {
            let rec = QueueRuleRecord {
                id: Uuid::new_v4().to_string(),
                profile_id: pid.clone(),
                position: r.position,
                name: r.name,
                matchers_json: serde_json::to_string(&r.matcher)
                    .map_err(|e| ApiError::bad_request(format!("invalid matcher: {e}")))?,
                action: r.action,
                priority: r.priority,
                destination_override: r.destination_override,
                auto_extract: r.auto_extract,
                enabled: r.enabled,
                created_at: now,
                updated_at: now,
            };
            state.store().upsert_queue_rule(&rec).await?;
        }
        imported_profiles += 1;
    }

    Ok(Json(serde_json::json!({
        "imported_profiles": imported_profiles
    })))
}

#[derive(Deserialize)]
struct EventsHistoryQuery {
    item_id: Option<String>,
    #[serde(default = "default_events_limit")]
    limit: u32,
}

fn default_events_limit() -> u32 {
    100
}

async fn get_events_history(
    State(state): State<AppState>,
    Query(query): Query<EventsHistoryQuery>,
) -> ApiResult<Json<Vec<TransferEvent>>> {
    let limit = query.limit.clamp(1, 500);
    let events = state
        .store()
        .list_events(query.item_id.as_deref(), limit)
        .await?;
    Ok(Json(events))
}

// -----------------------------------------------------------------------------
// SSE Live Telemetry (`GET /api/v1/events`)
// -----------------------------------------------------------------------------

async fn get_events_sse(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let alert_rx = state.telemetry().subscribe_alerts();
    let stream = futures_util::stream::unfold(
        (
            state,
            tokio::time::interval(Duration::from_millis(750)),
            alert_rx,
        ),
        |(state, mut ticker, mut alert_rx)| async move {
            tokio::select! {
                _ = ticker.tick() => {
                    let event = match state.build_telemetry_snapshot().await {
                        Ok(snapshot) => {
                            let data = serde_json::to_string(&snapshot).unwrap_or_else(|_| "{}".to_string());
                            Event::default().event("telemetry").data(data)
                        }
                        Err(err) => {
                            Event::default().event("error").data(err.to_string())
                        }
                    };
                    Some((Ok(event), (state, ticker, alert_rx)))
                }
                msg = alert_rx.recv() => {
                    let event = match msg {
                        Ok(alert) => Event::default().event("alert").data(alert),
                        Err(_) => Event::default().event("ping").data("ok"),
                    };
                    Some((Ok(event), (state, ticker, alert_rx)))
                }
            }
        },
    );

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}
