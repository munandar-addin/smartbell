use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Guru,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Guru => "guru",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "admin" => Some(Role::Admin),
            "guru" => Some(Role::Guru),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessToken {
    pub id: i64,
    pub token_code: String,
    pub owner_name: String,
    pub role: Role,
    pub is_active: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateTokenRequest {
    pub token_code: Option<String>,
    pub owner_name: String,
    pub role: Role,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateTokenRequest {
    pub owner_name: Option<String>,
    pub role: Option<Role>,
    pub is_active: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: i64,
    pub name: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProfileRequest {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub id: i64,
    pub profile_id: i64,
    pub day_of_week: i32,
    pub time_hhmmss: String,
    pub label: String,
    pub audio_filename: String,
    pub is_enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateScheduleRequest {
    pub profile_id: i64,
    pub day_of_week: i32,
    pub time_hhmmss: String,
    pub label: String,
    pub audio_filename: String,
    pub is_enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateScheduleRequest {
    pub day_of_week: Option<i32>,
    pub time_hhmmss: Option<String>,
    pub label: Option<String>,
    pub audio_filename: Option<String>,
    pub is_enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CopySchedulesRequest {
    pub profile_id: i64,
    pub source_day: i32,
    pub target_days: Vec<i32>,
    pub replace_existing: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CopySchedulesResponse {
    pub copied_count: usize,
    pub target_days: Vec<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupScheduleItem {
    pub day_of_week: i32,
    pub time_hhmmss: String,
    pub label: String,
    pub audio_filename: String,
    pub is_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupProfileItem {
    pub name: String,
    pub is_active: bool,
    pub schedules: Vec<BackupScheduleItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleBackupPayload {
    pub version: u32,
    pub exported_at: String,
    pub profiles: Vec<BackupProfileItem>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RestoreSchedulesRequest {
    pub backup: ScheduleBackupPayload,
    pub mode: Option<String>,
    pub fallback_missing_audio: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MissingAudioDetail {
    pub audio_filename: String,
    pub profile_name: String,
    pub day_of_week: i32,
    pub time_hhmmss: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreSchedulesResponse {
    pub restored_profiles: usize,
    pub restored_schedules: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PagingLog {
    pub id: i64,
    pub token_id: i64,
    pub owner_name_snapshot: String,
    pub started_at: String,
    pub duration_seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub school_name: String,
    pub school_logo: String,
    pub domain_url: String,
    pub master_volume: f32,
    pub master_muted: bool,
    pub chime_enabled: bool,
    pub start_minimized: bool,
    pub manual_bell_file: String,
    pub relay_port: String,
    pub max_paging_seconds: u64,
    pub output_device: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            school_name: "SmartBell Sekolah".to_string(),
            school_logo: String::new(),
            domain_url: String::new(),
            master_volume: 1.0,
            master_muted: false,
            chime_enabled: true,
            start_minimized: false,
            manual_bell_file: "bell_default.wav".to_string(),
            relay_port: String::new(),
            max_paging_seconds: 120,
            output_device: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateSettingsRequest {
    pub school_name: Option<String>,
    pub domain_url: Option<String>,
    pub master_volume: Option<f32>,
    pub master_muted: Option<bool>,
    pub chime_enabled: Option<bool>,
    pub start_minimized: Option<bool>,
    pub manual_bell_file: Option<String>,
    pub relay_port: Option<String>,
    pub max_paging_seconds: Option<u64>,
    pub output_device: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrandingInfo {
    pub school_name: String,
    pub has_logo: bool,
    pub logo_url: Option<String>,
    pub logo_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioFileInfo {
    pub filename: String,
    pub size_bytes: u64,
    pub is_system: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSpeaker {
    pub token_id: i64,
    pub owner_name: String,
    pub role: Role,
    pub started_at: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NextBellInfo {
    pub schedule_id: i64,
    pub label: String,
    pub time_hhmmss: String,
    pub audio_filename: String,
    pub day_of_week: i32,
    pub seconds_until: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemStatus {
    pub audio_engine_ready: bool,
    pub audio_engine_error: Option<String>,
    pub current_output_device: String,
    pub web_server_running: bool,
    pub web_server_addr: String,
    pub server_time: String,
    pub active_profile: Option<Profile>,
    pub next_bell: Option<NextBellInfo>,
    pub active_speaker: Option<ActiveSpeaker>,
    pub deferred_bell_pending: bool,
    pub relay_active: bool,
    pub settings: AppSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUser {
    pub token_id: i64,
    pub owner_name: String,
    pub role: Role,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    pub token: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoginResponse {
    pub session_token: String,
    pub user: AuthUser,
}
