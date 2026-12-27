use crate::audio::AudioEngine;
use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::models::{ActiveSpeaker, AudioFileInfo, AuthUser, BrandingInfo, SystemStatus};
use crate::relay::RelayController;
use base64::Engine;
use chrono::Local;
use rand::Rng;
use rust_embed::RustEmbed;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, Notify, RwLock};
use tracing::{info, warn};

#[derive(RustEmbed)]
#[folder = "assets/"]
struct DefaultAudioAssets;

#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub audio: AudioEngine,
    pub relay: RelayController,
    pub audio_dir: PathBuf,
    pub branding_dir: PathBuf,
    pub sessions: Arc<RwLock<HashMap<String, i64>>>,
    pub active_speaker: Arc<RwLock<Option<ActiveSpeaker>>>,
    pub paging_finished_notify: Arc<Notify>,
    pub deferred_bell_pending: Arc<AtomicBool>,
    pub ws_broadcast: broadcast::Sender<String>,
    pub web_server_running: Arc<AtomicBool>,
    pub web_server_addr: String,
}

impl AppState {
    pub fn initialize(data_dir: PathBuf) -> AppResult<Self> {
        let db_path = data_dir.join("smartbell.db");
        let audio_dir = data_dir.join("audio");
        let branding_dir = data_dir.join("branding");
        std::fs::create_dir_all(&audio_dir)
            .map_err(|e| AppError::Internal(format!("Gagal membuat folder audio: {e}")))?;
        std::fs::create_dir_all(&branding_dir)
            .map_err(|e| AppError::Internal(format!("Gagal membuat folder logo: {e}")))?;

        extract_default_audio_assets(&audio_dir);

        let db = Database::open(&db_path)?;
        let settings = db.get_settings()?;

        let audio = AudioEngine::start(
            settings.output_device.clone(),
            settings.master_volume,
            settings.master_muted,
        );
        let relay = RelayController::new(settings.relay_port.clone());
        let (ws_broadcast, _) = broadcast::channel(64);

        Ok(Self {
            db,
            audio,
            relay,
            audio_dir,
            branding_dir,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            active_speaker: Arc::new(RwLock::new(None)),
            paging_finished_notify: Arc::new(Notify::new()),
            deferred_bell_pending: Arc::new(AtomicBool::new(false)),
            ws_broadcast,
            web_server_running: Arc::new(AtomicBool::new(false)),
            web_server_addr: "127.0.0.1:8080".to_string(),
        })
    }

    pub async fn create_session(&self, token_id: i64) -> String {
        let session_token: String = {
            const HEX: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
            let mut rng = rand::thread_rng();
            (0..40)
                .map(|_| HEX[rng.gen_range(0..HEX.len())] as char)
                .collect()
        };
        let mut guard = self.sessions.write().await;
        guard.insert(session_token.clone(), token_id);
        session_token
    }

    pub async fn validate_session(&self, session_token: &str) -> AppResult<Option<AuthUser>> {
        let token_id = {
            let guard = self.sessions.read().await;
            guard.get(session_token).copied()
        };
        let Some(tid) = token_id else {
            return Ok(None);
        };
        match self.db.find_active_token_by_id(tid)? {
            Some(tok) => Ok(Some(AuthUser {
                token_id: tok.id,
                owner_name: tok.owner_name,
                role: tok.role,
            })),
            None => {
                // Token was revoked/disabled or deleted; purge session
                let mut guard = self.sessions.write().await;
                guard.remove(session_token);
                Ok(None)
            }
        }
    }

    pub async fn remove_session(&self, session_token: &str) {
        let mut guard = self.sessions.write().await;
        guard.remove(session_token);
    }

    pub fn broadcast_channel_status(&self, speaker: &Option<ActiveSpeaker>) {
        let payload = serde_json::json!({
            "type": "channel_status",
            "locked": speaker.is_some(),
            "speaker": speaker,
        });
        let _ = self.ws_broadcast.send(payload.to_string());
    }

    pub async fn get_system_status(&self) -> AppResult<SystemStatus> {
        let settings = self.db.get_settings()?;
        let active_profile = self.db.get_active_profile()?;
        let next_bell = self.db.get_next_bell()?;
        let active_speaker = self.active_speaker.read().await.clone();

        Ok(SystemStatus {
            audio_engine_ready: self.audio.is_ready(),
            audio_engine_error: self.audio.last_error(),
            current_output_device: self.audio.current_device_name(),
            web_server_running: self.web_server_running.load(Ordering::Acquire),
            web_server_addr: self.web_server_addr.clone(),
            server_time: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            active_profile,
            next_bell,
            active_speaker,
            deferred_bell_pending: self.deferred_bell_pending.load(Ordering::Acquire),
            relay_active: self.relay.is_active(),
            settings,
        })
    }

    pub fn resolve_audio_path(&self, filename: &str) -> AppResult<PathBuf> {
        let safe_name = Path::new(filename)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| AppError::BadRequest("Nama file audio tidak valid".into()))?;
        Ok(self.audio_dir.join(safe_name))
    }

    pub fn list_audio_files(&self) -> AppResult<Vec<AudioFileInfo>> {
        let entries = std::fs::read_dir(&self.audio_dir)
            .map_err(|e| AppError::Internal(format!("Gagal membaca folder audio: {e}")))?;
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            if ext != "wav" && ext != "mp3" {
                continue;
            }
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let is_system = matches!(name, "chime_start.wav" | "chime_end.wav");
            files.push(AudioFileInfo {
                filename: name.to_string(),
                size_bytes,
                is_system,
            });
        }
        files.sort_by(|a, b| a.filename.cmp(&b.filename));
        Ok(files)
    }

    pub async fn trigger_manual_bell(&self, filename: &str) -> AppResult<()> {
        let path = self.resolve_audio_path(filename)?;
        if !path.exists() {
            return Err(AppError::NotFound(format!(
                "File bel '{}' tidak ditemukan",
                filename
            )));
        }
        let state = self.clone();
        tokio::spawn(async move {
            let _guard = state.relay.acquire_with_warmup().await;
            if let Err(e) = state.audio.play_file_and_wait(&path).await {
                warn!("Gagal memutar bel manual: {e}");
            }
        });
        Ok(())
    }

    pub fn read_school_logo(&self) -> AppResult<Option<(Vec<u8>, String)>> {
        let settings = self.db.get_settings()?;
        let filename = settings.school_logo.trim();
        if filename.is_empty() {
            return Ok(None);
        }
        let safe_name = Path::new(filename)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if safe_name.is_empty() {
            return Ok(None);
        }
        let path = self.branding_dir.join(safe_name);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| AppError::Internal(format!("Gagal membaca logo sekolah: {e}")))?;
        let mime = mime_guess::from_path(&path)
            .first_or_octet_stream()
            .to_string();
        Ok(Some((bytes, mime)))
    }

    pub fn get_branding(&self, include_data_url: bool) -> AppResult<BrandingInfo> {
        let settings = self.db.get_settings()?;
        let logo = self.read_school_logo()?;
        let has_logo = logo.is_some();
        let logo_url = if has_logo {
            Some(format!("/api/branding/logo?v={}", settings.school_logo))
        } else {
            None
        };
        let logo_data_url = if include_data_url {
            logo.map(|(bytes, mime)| {
                let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                format!("data:{mime};base64,{b64}")
            })
        } else {
            None
        };
        Ok(BrandingInfo {
            school_name: settings.school_name,
            has_logo,
            logo_url,
            logo_data_url,
        })
    }

    pub fn save_school_logo(&self, ext: &str, bytes: &[u8]) -> AppResult<BrandingInfo> {
        // Remove previous logo files
        if let Ok(entries) = std::fs::read_dir(&self.branding_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        let stamp = Local::now().timestamp_millis();
        let filename = format!("school_logo_{stamp}.{ext}");
        let target = self.branding_dir.join(&filename);
        std::fs::write(&target, bytes)
            .map_err(|e| AppError::Internal(format!("Gagal menyimpan logo sekolah: {e}")))?;
        self.db.set_school_logo(&filename)?;
        self.get_branding(false)
    }

    pub fn delete_school_logo(&self) -> AppResult<BrandingInfo> {
        if let Ok(entries) = std::fs::read_dir(&self.branding_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        self.db.set_school_logo("")?;
        self.get_branding(false)
    }
}

fn extract_default_audio_assets(audio_dir: &Path) {
    for file_name in DefaultAudioAssets::iter() {
        let target = audio_dir.join(file_name.as_ref());
        if !target.exists() {
            if let Some(embedded) = DefaultAudioAssets::get(file_name.as_ref()) {
                if let Err(e) = std::fs::write(&target, embedded.data.as_ref()) {
                    warn!("Gagal mengekstrak aset audio default {}: {e}", file_name);
                } else {
                    info!("Extracted default audio asset: {}", target.display());
                }
            }
        }
    }
}
