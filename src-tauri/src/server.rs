use crate::error::{AppError, AppResult};
use crate::models::{
    ActiveSpeaker, AuthUser, BrandingInfo, CopySchedulesRequest, CopySchedulesResponse,
    CreateProfileRequest, CreateScheduleRequest, CreateTokenRequest, LoginRequest, LoginResponse,
    RestoreSchedulesRequest, RestoreSchedulesResponse, Role, ScheduleBackupPayload,
    UpdateScheduleRequest, UpdateSettingsRequest, UpdateTokenRequest,
};
use crate::relay::RelayGuard;
use crate::state::AppState;
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Extension, Multipart, Path as AxumPath, Query, Request, State,
    },
    http::{header, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::Local;
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::{error, info, warn};

const SESSION_COOKIE_NAME: &str = "smartbell_session";

#[derive(RustEmbed, Clone)]
#[folder = "web-ui/"]
struct WebAssets;

pub fn spawn_web_server(state: AppState) {
    tokio::spawn(async move {
        let addr = state.web_server_addr.clone();
        let app = build_router(state.clone());

        match tokio::net::TcpListener::bind(&addr).await {
            Ok(listener) => {
                state.web_server_running.store(true, Ordering::Release);
                info!("Embedded Axum Web Server listening on http://{addr}");
                if let Err(e) = axum::serve(listener, app).await {
                    error!("Axum server error: {e}");
                }
                state.web_server_running.store(false, Ordering::Release);
            }
            Err(e) => {
                error!("Failed to bind web server on {addr}: {e}");
                state.web_server_running.store(false, Ordering::Release);
            }
        }
    });
}

fn build_router(state: AppState) -> Router {
    let admin_routes = Router::new()
        .route("/api/tokens", get(list_tokens).post(create_token))
        .route("/api/tokens/{id}", patch(update_token).delete(delete_token))
        .route("/api/profiles", get(list_profiles).post(create_profile))
        .route("/api/profiles/{id}/activate", post(activate_profile))
        .route("/api/profiles/{id}", delete(delete_profile))
        .route("/api/schedules", get(list_schedules).post(create_schedule))
        .route("/api/schedules/copy", post(copy_schedules))
        .route("/api/schedules/backup", get(backup_schedules))
        .route("/api/schedules/restore", post(restore_schedules))
        .route(
            "/api/schedules/{id}",
            patch(update_schedule).delete(delete_schedule),
        )
        .route("/api/audio", get(list_audio_files))
        .route("/api/audio/upload", post(upload_audio_file))
        .route("/api/audio/play", post(play_manual_bell))
        .route("/api/audio/{filename}", delete(delete_audio_file))
        .route("/api/logs", get(list_all_logs))
        .route("/api/settings", get(get_settings).patch(update_settings))
        .route(
            "/api/branding/logo",
            post(upload_school_logo).delete(delete_school_logo),
        )
        .layer(middleware::from_fn(require_admin));

    let authed_routes = Router::new()
        .route("/api/auth/me", get(get_me))
        .route("/api/status", get(get_status))
        .route("/api/logs/recent", get(list_recent_logs))
        .route("/ws/paging", get(ws_paging_handler))
        .merge(admin_routes)
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    Router::new()
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/branding", get(get_public_branding))
        .route("/api/branding/logo", get(get_public_school_logo))
        .merge(authed_routes)
        .fallback(get(static_handler))
        .layer(DefaultBodyLimit::max(25 * 1024 * 1024))
        .with_state(state)
}

// ---------- Static Embedded Web UI ----------

async fn static_handler(uri: Uri) -> impl IntoResponse {
    let raw_path = uri.path().trim_start_matches('/');
    let path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(content) = WebAssets::get(path) {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        return (
            [
                (header::CONTENT_TYPE, mime.as_ref()),
                (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
                (header::PRAGMA, "no-cache"),
                (header::EXPIRES, "0"),
            ],
            content.data,
        )
            .into_response();
    }

    if !path.starts_with("api/") && !path.starts_with("ws/") {
        if let Some(index) = WebAssets::get("index.html") {
            return (
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
                    (header::PRAGMA, "no-cache"),
                    (header::EXPIRES, "0"),
                ],
                index.data,
            )
                .into_response();
        }
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("404 Not Found"))
        .unwrap()
}

// ---------- Auth Middleware & Handlers ----------

async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(req): Json<LoginRequest>,
) -> AppResult<(CookieJar, Json<LoginResponse>)> {
    let token_record = state
        .db
        .find_active_token_by_code(&req.token)?
        .ok_or_else(|| AppError::Unauthorized("Token tidak valid atau telah dinonaktifkan".into()))?;

    let session_token = state.create_session(token_record.id).await;
    let user = AuthUser {
        token_id: token_record.id,
        owner_name: token_record.owner_name,
        role: token_record.role,
    };

    let cookie = Cookie::build((SESSION_COOKIE_NAME, session_token.clone()))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .build();

    Ok((
        jar.add(cookie),
        Json(LoginResponse {
            session_token,
            user,
        }),
    ))
}

async fn logout(State(state): State<AppState>, jar: CookieJar, req: Request) -> (CookieJar, StatusCode) {
    if let Some(token) = extract_session_token(&jar, req.headers(), req.uri().query()) {
        state.remove_session(&token).await;
    }
    let mut removal = Cookie::from(SESSION_COOKIE_NAME);
    removal.set_path("/");
    (jar.remove(removal), StatusCode::NO_CONTENT)
}

async fn require_auth(
    State(state): State<AppState>,
    jar: CookieJar,
    mut req: Request,
    next: Next,
) -> Result<Response, AppError> {
    let session_token = extract_session_token(&jar, req.headers(), req.uri().query())
        .ok_or_else(|| AppError::Unauthorized("Sesi tidak ditemukan, silakan login".into()))?;

    let user = state
        .validate_session(&session_token)
        .await?
        .ok_or_else(|| AppError::Unauthorized("Sesi berakhir atau token telah dicabut".into()))?;

    req.extensions_mut().insert(user);
    Ok(next.run(req).await)
}

async fn require_admin(
    Extension(user): Extension<AuthUser>,
    req: Request,
    next: Next,
) -> Result<Response, AppError> {
    if user.role != Role::Admin {
        return Err(AppError::Forbidden(
            "Akses ditolak: hanya untuk role Admin".into(),
        ));
    }
    Ok(next.run(req).await)
}

fn extract_session_token(
    jar: &CookieJar,
    headers: &axum::http::HeaderMap,
    query: Option<&str>,
) -> Option<String> {
    if let Some(auth_val) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = auth_val.strip_prefix("Bearer ") {
            let trimmed = bearer.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    if let Some(c) = jar.get(SESSION_COOKIE_NAME) {
        let trimmed = c.value().trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("session=") {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

// ---------- General Authenticated Routes ----------

async fn get_me(Extension(user): Extension<AuthUser>) -> Json<AuthUser> {
    Json(user)
}

async fn get_status(State(state): State<AppState>) -> AppResult<Json<crate::models::SystemStatus>> {
    Ok(Json(state.get_system_status().await?))
}

async fn list_recent_logs(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<crate::models::PagingLog>>> {
    Ok(Json(state.db.list_paging_logs(5)?))
}

// ---------- Admin Routes ----------

async fn list_tokens(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<crate::models::AccessToken>>> {
    Ok(Json(state.db.list_tokens()?))
}

async fn create_token(
    State(state): State<AppState>,
    Json(req): Json<CreateTokenRequest>,
) -> AppResult<(StatusCode, Json<crate::models::AccessToken>)> {
    let created = state.db.create_token(req)?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_token(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<UpdateTokenRequest>,
) -> AppResult<Json<crate::models::AccessToken>> {
    Ok(Json(state.db.update_token(id, req)?))
}

async fn delete_token(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<StatusCode> {
    state.db.delete_token(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_profiles(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<crate::models::Profile>>> {
    Ok(Json(state.db.list_profiles()?))
}

async fn create_profile(
    State(state): State<AppState>,
    Json(req): Json<CreateProfileRequest>,
) -> AppResult<(StatusCode, Json<crate::models::Profile>)> {
    Ok((StatusCode::CREATED, Json(state.db.create_profile(req)?)))
}

async fn activate_profile(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<Json<crate::models::Profile>> {
    Ok(Json(state.db.activate_profile(id)?))
}

async fn delete_profile(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<StatusCode> {
    state.db.delete_profile(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ScheduleQuery {
    profile_id: Option<i64>,
}

async fn list_schedules(
    State(state): State<AppState>,
    Query(q): Query<ScheduleQuery>,
) -> AppResult<Json<Vec<crate::models::Schedule>>> {
    Ok(Json(state.db.list_schedules(q.profile_id)?))
}

async fn create_schedule(
    State(state): State<AppState>,
    Json(req): Json<CreateScheduleRequest>,
) -> AppResult<(StatusCode, Json<crate::models::Schedule>)> {
    Ok((StatusCode::CREATED, Json(state.db.create_schedule(req)?)))
}

async fn update_schedule(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<UpdateScheduleRequest>,
) -> AppResult<Json<crate::models::Schedule>> {
    Ok(Json(state.db.update_schedule(id, req)?))
}

async fn delete_schedule(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> AppResult<StatusCode> {
    state.db.delete_schedule(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn copy_schedules(
    State(state): State<AppState>,
    Json(req): Json<CopySchedulesRequest>,
) -> AppResult<Json<CopySchedulesResponse>> {
    Ok(Json(state.db.copy_schedules_to_days(req)?))
}

async fn backup_schedules(State(state): State<AppState>) -> AppResult<impl IntoResponse> {
    let backup: ScheduleBackupPayload = state.db.export_schedule_backup()?;
    let json = serde_json::to_string_pretty(&backup)
        .map_err(|e| AppError::Internal(format!("Gagal serialisasi backup: {e}")))?;
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let disposition = format!("attachment; filename=\"smartbell-jadwal-backup-{stamp}.json\"");
    Ok((
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (
                header::CACHE_CONTROL,
                "no-store, no-cache, must-revalidate".to_string(),
            ),
        ],
        json,
    ))
}

async fn restore_schedules(
    State(state): State<AppState>,
    Json(req): Json<RestoreSchedulesRequest>,
) -> AppResult<Json<RestoreSchedulesResponse>> {
    let available: std::collections::HashSet<String> = state
        .list_audio_files()?
        .into_iter()
        .map(|f| f.filename)
        .collect();
    Ok(Json(state.db.restore_schedule_backup(req, &available)?))
}

async fn list_audio_files(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<crate::models::AudioFileInfo>>> {
    Ok(Json(state.list_audio_files()?))
}

async fn upload_audio_file(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> AppResult<Json<crate::models::AudioFileInfo>> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Multipart error: {e}")))?
    {
        let Some(orig_name) = field.file_name().map(|s| s.to_string()) else {
            continue;
        };
        let sanitized = sanitize_audio_filename(&orig_name)?;
        let data = field
            .bytes()
            .await
            .map_err(|e| AppError::BadRequest(format!("Gagal membaca file: {e}")))?;

        if data.is_empty() {
            return Err(AppError::BadRequest("File audio kosong".into()));
        }

        let target = state.audio_dir.join(&sanitized);
        tokio::fs::write(&target, &data)
            .await
            .map_err(|e| AppError::Internal(format!("Gagal menyimpan file audio: {e}")))?;

        let is_system = matches!(sanitized.as_str(), "chime_start.wav" | "chime_end.wav");
        return Ok(Json(crate::models::AudioFileInfo {
            filename: sanitized,
            size_bytes: data.len() as u64,
            is_system,
        }));
    }

    Err(AppError::BadRequest("Tidak ada file audio yang diunggah".into()))
}

#[derive(Deserialize)]
struct PlayAudioRequest {
    filename: String,
}

async fn play_manual_bell(
    State(state): State<AppState>,
    Json(req): Json<PlayAudioRequest>,
) -> AppResult<StatusCode> {
    state.trigger_manual_bell(&req.filename).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn delete_audio_file(
    State(state): State<AppState>,
    AxumPath(filename): AxumPath<String>,
) -> AppResult<StatusCode> {
    if matches!(
        filename.as_str(),
        "chime_start.wav" | "chime_end.wav" | "bell_default.wav"
    ) {
        return Err(AppError::BadRequest(
            "File audio bawaan sistem tidak dapat dihapus".into(),
        ));
    }
    let path = state.resolve_audio_path(&filename)?;
    if !path.exists() {
        return Err(AppError::NotFound("File audio tidak ditemukan".into()));
    }
    tokio::fs::remove_file(&path)
        .await
        .map_err(|e| AppError::Internal(format!("Gagal menghapus file: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_all_logs(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<crate::models::PagingLog>>> {
    Ok(Json(state.db.list_paging_logs(200)?))
}

async fn get_settings(
    State(state): State<AppState>,
) -> AppResult<Json<crate::models::AppSettings>> {
    Ok(Json(state.db.get_settings()?))
}

async fn update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> AppResult<Json<crate::models::AppSettings>> {
    let updated = state.db.update_settings(req)?;
    state
        .audio
        .set_volume(updated.master_volume, updated.master_muted)?;
    state.relay.set_port(updated.relay_port.clone());
    Ok(Json(updated))
}

async fn get_public_branding(State(state): State<AppState>) -> AppResult<Json<BrandingInfo>> {
    Ok(Json(state.get_branding(false)?))
}

async fn get_public_school_logo(State(state): State<AppState>) -> AppResult<Response> {
    let Some((bytes, mime)) = state.read_school_logo()? else {
        return Err(AppError::NotFound("Logo sekolah belum diatur".into()));
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (
                header::CACHE_CONTROL,
                "no-store, no-cache, must-revalidate".to_string(),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn upload_school_logo(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> AppResult<Json<BrandingInfo>> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Multipart error: {e}")))?
    {
        let Some(orig_name) = field.file_name().map(|s| s.to_string()) else {
            continue;
        };
        let ext = std::path::Path::new(&orig_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "svg") {
            return Err(AppError::BadRequest(
                "Format logo harus PNG, JPG, WEBP, atau SVG".into(),
            ));
        }
        let data = field
            .bytes()
            .await
            .map_err(|e| AppError::BadRequest(format!("Gagal membaca file logo: {e}")))?;
        if data.is_empty() {
            return Err(AppError::BadRequest("File logo kosong".into()));
        }
        if data.len() > 5 * 1024 * 1024 {
            return Err(AppError::BadRequest(
                "Ukuran logo maksimal 5 MB".into(),
            ));
        }
        return Ok(Json(state.save_school_logo(&ext, &data)?));
    }
    Err(AppError::BadRequest("Tidak ada file logo yang diunggah".into()))
}

async fn delete_school_logo(State(state): State<AppState>) -> AppResult<Json<BrandingInfo>> {
    Ok(Json(state.delete_school_logo()?))
}

fn sanitize_audio_filename(raw: &str) -> AppResult<String> {
    let base = std::path::Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| AppError::BadRequest("Nama file tidak valid".into()))?;
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let lower = cleaned.to_lowercase();
    if !lower.ends_with(".mp3") && !lower.ends_with(".wav") {
        return Err(AppError::BadRequest(
            "Format file harus .mp3 atau .wav".into(),
        ));
    }
    Ok(cleaned)
}

// ---------- WebSocket Live Paging Handler ----------

#[derive(Deserialize)]
struct PagingControlMsg {
    action: String,
}

#[derive(Serialize)]
struct PagingEventMsg<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_seconds: Option<u64>,
}

struct OwnedPagingSession {
    session_id: String,
    log_id: i64,
    started_at: Instant,
    stream_ready: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    relay_guard: Arc<tokio::sync::Mutex<Option<RelayGuard>>>,
    timeout_handle: tokio::task::JoinHandle<()>,
}

async fn ws_paging_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Extension(user): Extension<AuthUser>,
) -> Response {
    ws.on_upgrade(move |socket| handle_paging_socket(socket, state, user))
}

async fn handle_paging_socket(socket: WebSocket, state: AppState, user: AuthUser) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut broadcast_rx = state.ws_broadcast.subscribe();
    let (direct_tx, mut direct_rx) = mpsc::channel::<String>(32);

    // Send initial channel status snapshot
    {
        let current = state.active_speaker.read().await.clone();
        let init_payload = serde_json::json!({
            "type": "channel_status",
            "locked": current.is_some(),
            "speaker": current,
        });
        if ws_tx
            .send(Message::Text(init_payload.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }

    // Writer task forwarding both global channel broadcasts and direct replies to this client
    let writer_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                msg = direct_rx.recv() => {
                    match msg {
                        Some(txt) => {
                            if ws_tx.send(Message::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                bcast = broadcast_rx.recv() => {
                    match bcast {
                        Ok(txt) => {
                            if ws_tx.send(Message::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    let (internal_cmd_tx, mut internal_cmd_rx) = mpsc::channel::<&'static str>(4);
    let mut owned_session: Option<OwnedPagingSession> = None;

    loop {
        tokio::select! {
            internal_cmd = internal_cmd_rx.recv() => {
                if let Some("timeout") = internal_cmd {
                    if let Some(sess) = owned_session.take() {
                        finish_paging_session(&state, sess, &direct_tx, Some("Batas waktu bicara tercapai, saluran ditutup otomatis.".into())).await;
                    }
                }
            }
            ws_item = ws_rx.next() => {
                let Some(Ok(msg)) = ws_item else {
                    break;
                };
                match msg {
                    Message::Text(txt) => {
                        let Ok(ctrl) = serde_json::from_str::<PagingControlMsg>(&txt) else {
                            continue;
                        };
                        match ctrl.action.as_str() {
                            "start" => {
                                if owned_session.is_some() {
                                    continue;
                                }
                                // Verify token is still active in DB
                                match state.db.find_active_token_by_id(user.token_id) {
                                    Ok(Some(_)) => {}
                                    _ => {
                                        let err_json = serde_json::to_string(&PagingEventMsg {
                                            kind: "error",
                                            message: Some("Token akses Anda tidak aktif atau telah dicabut".into()),
                                            max_seconds: None,
                                        }).unwrap_or_default();
                                        let _ = direct_tx.send(err_json).await;
                                        break;
                                    }
                                }

                                let session_id = format!("{}-{}", user.token_id, Local::now().timestamp_millis());
                                let speaker = ActiveSpeaker {
                                    token_id: user.token_id,
                                    owner_name: user.owner_name.clone(),
                                    role: user.role.clone(),
                                    started_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                                    session_id: session_id.clone(),
                                };

                                // Atomic Channel Lock check & acquire
                                let lock_conflict = {
                                    let mut guard = state.active_speaker.write().await;
                                    if let Some(existing) = guard.as_ref() {
                                        Some(existing.owner_name.clone())
                                    } else {
                                        *guard = Some(speaker.clone());
                                        None
                                    }
                                };

                                if let Some(other_owner) = lock_conflict {
                                    let err_json = serde_json::to_string(&PagingEventMsg {
                                        kind: "error",
                                        message: Some(format!("Saluran sedang digunakan oleh {other_owner}")),
                                        max_seconds: None,
                                    }).unwrap_or_default();
                                    let _ = direct_tx.send(err_json).await;
                                    continue;
                                }

                                let log_id = state.db.insert_paging_log(user.token_id, &user.owner_name).unwrap_or(0);
                                state.broadcast_channel_status(&Some(speaker));
                                info!("Live paging started by '{}' (log_id={})", user.owner_name, log_id);

                                let settings = state.db.get_settings().unwrap_or_default();
                                let max_secs = settings.max_paging_seconds;
                                let chime_enabled = settings.chime_enabled;

                                let stream_ready = Arc::new(AtomicBool::new(false));
                                let cancelled = Arc::new(AtomicBool::new(false));
                                let relay_guard_slot = Arc::new(tokio::sync::Mutex::new(None));

                                // Spawn warmup + chime_start -> open audio stream
                                let prep_state = state.clone();
                                let prep_ready = stream_ready.clone();
                                let prep_cancelled = cancelled.clone();
                                let prep_relay = relay_guard_slot.clone();
                                let prep_tx = direct_tx.clone();
                                tokio::spawn(async move {
                                    let guard = prep_state.relay.acquire_with_warmup().await;
                                    {
                                        let mut rg = prep_relay.lock().await;
                                        *rg = Some(guard);
                                    }
                                    if prep_cancelled.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if chime_enabled {
                                        if let Ok(chime_path) = prep_state.resolve_audio_path("chime_start.wav") {
                                            if chime_path.exists() {
                                                let _ = prep_state.audio.play_file_and_wait(&chime_path).await;
                                            }
                                        }
                                    }
                                    if prep_cancelled.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if let Err(e) = prep_state.audio.start_paging_stream() {
                                        warn!("Failed to start paging stream: {e}");
                                        return;
                                    }
                                    prep_ready.store(true, Ordering::Release);
                                    let ready_json = serde_json::to_string(&PagingEventMsg {
                                        kind: "paging_ready",
                                        message: None,
                                        max_seconds: Some(max_secs),
                                    }).unwrap_or_default();
                                    let _ = prep_tx.send(ready_json).await;
                                });

                                // Safety timeout task
                                let timeout_tx = internal_cmd_tx.clone();
                                let timeout_handle = tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_secs(max_secs)).await;
                                    let _ = timeout_tx.send("timeout").await;
                                });

                                owned_session = Some(OwnedPagingSession {
                                    session_id,
                                    log_id,
                                    started_at: Instant::now(),
                                    stream_ready,
                                    cancelled,
                                    relay_guard: relay_guard_slot,
                                    timeout_handle,
                                });
                            }
                            "stop" => {
                                if let Some(sess) = owned_session.take() {
                                    finish_paging_session(&state, sess, &direct_tx, None).await;
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Binary(pcm_bytes) => {
                        if let Some(sess) = owned_session.as_ref() {
                            if sess.stream_ready.load(Ordering::Acquire) {
                                state.audio.push_paging_pcm_le(&pcm_bytes);
                            }
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    if let Some(sess) = owned_session.take() {
        finish_paging_session(&state, sess, &direct_tx, None).await;
    }

    writer_handle.abort();
}

async fn finish_paging_session(
    state: &AppState,
    sess: OwnedPagingSession,
    direct_tx: &mpsc::Sender<String>,
    reason: Option<String>,
) {
    sess.timeout_handle.abort();
    sess.cancelled.store(true, Ordering::Release);
    state.audio.stop_paging_stream();

    let duration_secs = sess.started_at.elapsed().as_secs() as i64;
    if sess.log_id > 0 {
        let _ = state.db.finish_paging_log(sess.log_id, duration_secs);
    }

    // Play chime_end.wav if enabled and session actually started streaming
    let chime_enabled = state
        .db
        .get_settings()
        .map(|s| s.chime_enabled)
        .unwrap_or(true);
    if chime_enabled && sess.stream_ready.load(Ordering::Acquire) {
        if let Ok(chime_path) = state.resolve_audio_path("chime_end.wav") {
            if chime_path.exists() {
                let _ = state.audio.play_file_and_wait(&chime_path).await;
            }
        }
    }

    // Release relay guard after chime_end completes
    {
        let mut rg = sess.relay_guard.lock().await;
        *rg = None;
    }

    // Release channel lock only if we still own it
    {
        let mut guard = state.active_speaker.write().await;
        if guard
            .as_ref()
            .map_or(false, |s| s.session_id == sess.session_id)
        {
            *guard = None;
        }
    }

    state.broadcast_channel_status(&None);
    state.paging_finished_notify.notify_waiters();

    let stopped_json = serde_json::to_string(&PagingEventMsg {
        kind: "paging_stopped",
        message: reason,
        max_seconds: None,
    })
    .unwrap_or_default();
    let _ = direct_tx.send(stopped_json).await;
    info!("Live paging ended (log_id={}, duration={}s)", sess.log_id, duration_secs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_router_and_bind() {
        let tmp = std::env::temp_dir().join("smartbell_test_router");
        let _ = std::fs::remove_dir_all(&tmp);
        let state = AppState::initialize(tmp.clone()).expect("init state");
        let _router = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:18080")
            .await
            .expect("bind");
        drop(listener);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

