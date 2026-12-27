use crate::error::{AppError, AppResult};
use crate::models::{
    AccessToken, AppSettings, BackupProfileItem, BackupScheduleItem, CopySchedulesRequest,
    CopySchedulesResponse, CreateProfileRequest, CreateScheduleRequest, CreateTokenRequest,
    MissingAudioDetail, NextBellInfo, PagingLog, Profile, RestoreSchedulesRequest,
    RestoreSchedulesResponse, Role, Schedule, ScheduleBackupPayload, UpdateScheduleRequest,
    UpdateSettingsRequest, UpdateTokenRequest,
};
use chrono::{Datelike, Local, NaiveTime};
use rand::Rng;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(db_path: &Path) -> AppResult<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::Internal(format!("Failed to create db dir: {e}")))?;
        }
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            ",
        )?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.init_schema()?;
        db.seed_defaults()?;
        Ok(db)
    }

    fn with_conn<F, T>(&self, f: F) -> AppResult<T>
    where
        F: FnOnce(&Connection) -> AppResult<T>,
    {
        let guard = self
            .conn
            .lock()
            .map_err(|_| AppError::Internal("Database mutex poisoned".to_string()))?;
        f(&guard)
    }

    fn init_schema(&self) -> AppResult<()> {
        self.with_conn(|conn| {
            conn.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS access_tokens (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    token_code TEXT NOT NULL UNIQUE,
                    owner_name TEXT NOT NULL,
                    role TEXT NOT NULL CHECK(role IN ('admin', 'guru')),
                    is_active INTEGER NOT NULL DEFAULT 1,
                    created_at TEXT NOT NULL
                );
                CREATE UNIQUE INDEX IF NOT EXISTS idx_access_tokens_code
                    ON access_tokens(token_code);

                CREATE TABLE IF NOT EXISTS profiles (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE,
                    is_active INTEGER NOT NULL DEFAULT 0
                );

                CREATE TABLE IF NOT EXISTS schedules (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    profile_id INTEGER NOT NULL,
                    day_of_week INTEGER NOT NULL CHECK(day_of_week BETWEEN 0 AND 6),
                    time_hhmmss TEXT NOT NULL,
                    label TEXT NOT NULL,
                    audio_filename TEXT NOT NULL,
                    is_enabled INTEGER NOT NULL DEFAULT 1,
                    FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
                );
                CREATE INDEX IF NOT EXISTS idx_schedules_profile_day
                    ON schedules(profile_id, day_of_week, time_hhmmss);

                CREATE TABLE IF NOT EXISTS paging_logs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    token_id INTEGER NOT NULL,
                    owner_name_snapshot TEXT NOT NULL,
                    started_at TEXT NOT NULL,
                    duration_seconds INTEGER NOT NULL DEFAULT 0
                );

                CREATE TABLE IF NOT EXISTS settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                ",
            )?;
            Ok(())
        })
    }

    fn seed_defaults(&self) -> AppResult<()> {
        self.with_conn(|conn| {
            let token_count: i64 =
                conn.query_row("SELECT COUNT(*) FROM access_tokens", [], |r| r.get(0))?;
            if token_count == 0 {
                let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                conn.execute(
                    "INSERT INTO access_tokens (token_code, owner_name, role, is_active, created_at)
                     VALUES (?1, ?2, ?3, 1, ?4)",
                    params!["ADMIN-2026", "Administrator", "admin", &now],
                )?;
                conn.execute(
                    "INSERT INTO access_tokens (token_code, owner_name, role, is_active, created_at)
                     VALUES (?1, ?2, ?3, 1, ?4)",
                    params!["GURU-01", "Guru Piket", "guru", &now],
                )?;
            }

            let profile_count: i64 =
                conn.query_row("SELECT COUNT(*) FROM profiles", [], |r| r.get(0))?;
            if profile_count == 0 {
                conn.execute(
                    "INSERT INTO profiles (name, is_active) VALUES ('Reguler', 1)",
                    [],
                )?;
                let reguler_id = conn.last_insert_rowid();
                conn.execute("INSERT INTO profiles (name, is_active) VALUES ('Ujian', 0)", [])?;
                conn.execute(
                    "INSERT INTO profiles (name, is_active) VALUES ('Ramadan', 0)",
                    [],
                )?;
                conn.execute("INSERT INTO profiles (name, is_active) VALUES ('Libur', 0)", [])?;

                // Seed example weekday morning bells on Reguler profile (Monday=1..Friday=5)
                for day in 1..=5 {
                    conn.execute(
                        "INSERT INTO schedules (profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled)
                         VALUES (?1, ?2, '07:00:00', 'Bel Masuk Jam Pertama', 'bell_default.wav', 1)",
                        params![reguler_id, day],
                    )?;
                }
            }

            let defaults = [
                ("school_name", "SmartBell Sekolah"),
                ("school_logo", ""),
                ("domain_url", ""),
                ("master_volume", "1.0"),
                ("master_muted", "false"),
                ("chime_enabled", "true"),
                ("start_minimized", "false"),
                ("manual_bell_file", "bell_default.wav"),
                ("relay_port", ""),
                ("max_paging_seconds", "120"),
                ("output_device", ""),
            ];
            for (k, v) in defaults {
                conn.execute(
                    "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
                    params![k, v],
                )?;
            }

            Ok(())
        })
    }

    // ---------- Access Tokens ----------

    pub fn find_active_token_by_code(&self, code: &str) -> AppResult<Option<AccessToken>> {
        let normalized = code.trim().to_uppercase();
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, token_code, owner_name, role, is_active, created_at
                 FROM access_tokens
                 WHERE UPPER(token_code) = ?1 AND is_active = 1",
            )?;
            let item = stmt.query_row(params![normalized], row_to_token).optional()?;
            Ok(item)
        })
    }

    pub fn find_active_token_by_id(&self, id: i64) -> AppResult<Option<AccessToken>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, token_code, owner_name, role, is_active, created_at
                 FROM access_tokens
                 WHERE id = ?1 AND is_active = 1",
            )?;
            let item = stmt.query_row(params![id], row_to_token).optional()?;
            Ok(item)
        })
    }

    pub fn list_tokens(&self) -> AppResult<Vec<AccessToken>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, token_code, owner_name, role, is_active, created_at
                 FROM access_tokens
                 ORDER BY CASE role WHEN 'admin' THEN 0 ELSE 1 END, id ASC",
            )?;
            let rows = stmt.query_map([], row_to_token)?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            Ok(list)
        })
    }

    pub fn create_token(&self, req: CreateTokenRequest) -> AppResult<AccessToken> {
        let owner_name = req.owner_name.trim().to_string();
        if owner_name.is_empty() {
            return Err(AppError::BadRequest(
                "Nama pemilik token tidak boleh kosong".into(),
            ));
        }

        let code = match req.token_code {
            Some(c) if !c.trim().is_empty() => {
                let cleaned = c.trim().to_uppercase();
                if cleaned.len() < 4 || cleaned.len() > 24 {
                    return Err(AppError::BadRequest(
                        "Panjang kode token harus 4-24 karakter".into(),
                    ));
                }
                cleaned
            }
            _ => generate_token_code(&req.role),
        };

        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        self.with_conn(|conn| {
            let res = conn.execute(
                "INSERT INTO access_tokens (token_code, owner_name, role, is_active, created_at)
                 VALUES (?1, ?2, ?3, 1, ?4)",
                params![code, owner_name, req.role.as_str(), now],
            );
            if let Err(rusqlite::Error::SqliteFailure(err, _)) = &res {
                if err.code == rusqlite::ErrorCode::ConstraintViolation {
                    return Err(AppError::Conflict(format!(
                        "Token '{code}' sudah digunakan"
                    )));
                }
            }
            res?;
            let id = conn.last_insert_rowid();
            let token = conn.query_row(
                "SELECT id, token_code, owner_name, role, is_active, created_at
                 FROM access_tokens WHERE id = ?1",
                params![id],
                row_to_token,
            )?;
            Ok(token)
        })
    }

    pub fn update_token(&self, id: i64, req: UpdateTokenRequest) -> AppResult<AccessToken> {
        self.with_conn(|conn| {
            let existing = conn
                .query_row(
                    "SELECT id, token_code, owner_name, role, is_active, created_at
                     FROM access_tokens WHERE id = ?1",
                    params![id],
                    row_to_token,
                )
                .optional()?
                .ok_or_else(|| AppError::NotFound("Token tidak ditemukan".into()))?;

            let owner_name = req
                .owner_name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(existing.owner_name);
            let role = req.role.unwrap_or(existing.role);
            let is_active = req.is_active.unwrap_or(existing.is_active);

            if existing.role == Role::Admin && (!is_active || role != Role::Admin) {
                let other_active_admins: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM access_tokens WHERE role = 'admin' AND is_active = 1 AND id != ?1",
                    params![id],
                    |r| r.get(0),
                )?;
                if other_active_admins == 0 {
                    return Err(AppError::BadRequest(
                        "Minimal harus ada 1 token admin aktif".into(),
                    ));
                }
            }

            conn.execute(
                "UPDATE access_tokens SET owner_name = ?1, role = ?2, is_active = ?3 WHERE id = ?4",
                params![owner_name, role.as_str(), is_active as i32, id],
            )?;

            let updated = conn.query_row(
                "SELECT id, token_code, owner_name, role, is_active, created_at
                 FROM access_tokens WHERE id = ?1",
                params![id],
                row_to_token,
            )?;
            Ok(updated)
        })
    }

    pub fn delete_token(&self, id: i64) -> AppResult<()> {
        self.with_conn(|conn| {
            let existing = conn
                .query_row(
                    "SELECT id, token_code, owner_name, role, is_active, created_at
                     FROM access_tokens WHERE id = ?1",
                    params![id],
                    row_to_token,
                )
                .optional()?
                .ok_or_else(|| AppError::NotFound("Token tidak ditemukan".into()))?;

            if existing.role == Role::Admin && existing.is_active {
                let other_active_admins: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM access_tokens WHERE role = 'admin' AND is_active = 1 AND id != ?1",
                    params![id],
                    |r| r.get(0),
                )?;
                if other_active_admins == 0 {
                    return Err(AppError::BadRequest(
                        "Tidak dapat menghapus satu-satunya token admin aktif".into(),
                    ));
                }
            }

            conn.execute("DELETE FROM access_tokens WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    // ---------- Profiles & Schedules ----------

    pub fn list_profiles(&self) -> AppResult<Vec<Profile>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT id, name, is_active FROM profiles ORDER BY id ASC")?;
            let rows = stmt.query_map([], |r| {
                Ok(Profile {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    is_active: r.get::<_, i32>(2)? != 0,
                })
            })?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            Ok(list)
        })
    }

    pub fn get_active_profile(&self) -> AppResult<Option<Profile>> {
        self.with_conn(|conn| {
            let profile = conn
                .query_row(
                    "SELECT id, name, is_active FROM profiles WHERE is_active = 1 LIMIT 1",
                    [],
                    |r| {
                        Ok(Profile {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            is_active: r.get::<_, i32>(2)? != 0,
                        })
                    },
                )
                .optional()?;
            Ok(profile)
        })
    }

    pub fn create_profile(&self, req: CreateProfileRequest) -> AppResult<Profile> {
        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::BadRequest("Nama profil wajib diisi".into()));
        }
        self.with_conn(|conn| {
            let res = conn.execute(
                "INSERT INTO profiles (name, is_active) VALUES (?1, 0)",
                params![name],
            );
            if let Err(rusqlite::Error::SqliteFailure(err, _)) = &res {
                if err.code == rusqlite::ErrorCode::ConstraintViolation {
                    return Err(AppError::Conflict(format!("Profil '{name}' sudah ada")));
                }
            }
            res?;
            let id = conn.last_insert_rowid();
            Ok(Profile {
                id,
                name,
                is_active: false,
            })
        })
    }

    pub fn activate_profile(&self, id: i64) -> AppResult<Profile> {
        self.with_conn(|conn| {
            let exists: Option<String> = conn
                .query_row("SELECT name FROM profiles WHERE id = ?1", params![id], |r| {
                    r.get(0)
                })
                .optional()?;
            let name = exists.ok_or_else(|| AppError::NotFound("Profil tidak ditemukan".into()))?;

            conn.execute("UPDATE profiles SET is_active = 0", [])?;
            conn.execute("UPDATE profiles SET is_active = 1 WHERE id = ?1", params![id])?;
            Ok(Profile {
                id,
                name,
                is_active: true,
            })
        })
    }

    pub fn delete_profile(&self, id: i64) -> AppResult<()> {
        self.with_conn(|conn| {
            let is_active: Option<i32> = conn
                .query_row(
                    "SELECT is_active FROM profiles WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?;
            let is_active =
                is_active.ok_or_else(|| AppError::NotFound("Profil tidak ditemukan".into()))?;
            if is_active != 0 {
                return Err(AppError::BadRequest(
                    "Tidak dapat menghapus profil yang sedang aktif".into(),
                ));
            }
            conn.execute("DELETE FROM profiles WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    pub fn list_schedules(&self, profile_id: Option<i64>) -> AppResult<Vec<Schedule>> {
        self.with_conn(|conn| {
            let sql = match profile_id {
                Some(_) => {
                    "SELECT id, profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled
                     FROM schedules WHERE profile_id = ?1
                     ORDER BY day_of_week ASC, time_hhmmss ASC"
                }
                None => {
                    "SELECT id, profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled
                     FROM schedules
                     ORDER BY profile_id ASC, day_of_week ASC, time_hhmmss ASC"
                }
            };
            let mut stmt = conn.prepare(sql)?;
            let mut list = Vec::new();
            if let Some(pid) = profile_id {
                let rows = stmt.query_map(params![pid], row_to_schedule)?;
                for row in rows {
                    list.push(row?);
                }
            } else {
                let rows = stmt.query_map([], row_to_schedule)?;
                for row in rows {
                    list.push(row?);
                }
            }
            Ok(list)
        })
    }

    pub fn create_schedule(&self, req: CreateScheduleRequest) -> AppResult<Schedule> {
        validate_day(req.day_of_week)?;
        let time_hhmmss = normalize_hhmmss(&req.time_hhmmss)?;
        let label = req.label.trim().to_string();
        if label.is_empty() {
            return Err(AppError::BadRequest("Label jadwal wajib diisi".into()));
        }
        let audio = req.audio_filename.trim().to_string();
        if audio.is_empty() {
            return Err(AppError::BadRequest("File audio wajib dipilih".into()));
        }
        let enabled = req.is_enabled.unwrap_or(true);

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO schedules (profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    req.profile_id,
                    req.day_of_week,
                    time_hhmmss,
                    label,
                    audio,
                    enabled as i32
                ],
            )?;
            let id = conn.last_insert_rowid();
            let sched = conn.query_row(
                "SELECT id, profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled
                 FROM schedules WHERE id = ?1",
                params![id],
                row_to_schedule,
            )?;
            Ok(sched)
        })
    }

    pub fn update_schedule(&self, id: i64, req: UpdateScheduleRequest) -> AppResult<Schedule> {
        self.with_conn(|conn| {
            let existing = conn
                .query_row(
                    "SELECT id, profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled
                     FROM schedules WHERE id = ?1",
                    params![id],
                    row_to_schedule,
                )
                .optional()?
                .ok_or_else(|| AppError::NotFound("Jadwal tidak ditemukan".into()))?;

            let day_of_week = match req.day_of_week {
                Some(d) => {
                    validate_day(d)?;
                    d
                }
                None => existing.day_of_week,
            };
            let time_hhmmss = match req.time_hhmmss {
                Some(t) => normalize_hhmmss(&t)?,
                None => existing.time_hhmmss,
            };
            let label = req
                .label
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(existing.label);
            let audio_filename = req
                .audio_filename
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(existing.audio_filename);
            let is_enabled = req.is_enabled.unwrap_or(existing.is_enabled);

            conn.execute(
                "UPDATE schedules
                 SET day_of_week = ?1, time_hhmmss = ?2, label = ?3, audio_filename = ?4, is_enabled = ?5
                 WHERE id = ?6",
                params![
                    day_of_week,
                    time_hhmmss,
                    label,
                    audio_filename,
                    is_enabled as i32,
                    id
                ],
            )?;

            let updated = conn.query_row(
                "SELECT id, profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled
                 FROM schedules WHERE id = ?1",
                params![id],
                row_to_schedule,
            )?;
            Ok(updated)
        })
    }

    pub fn delete_schedule(&self, id: i64) -> AppResult<()> {
        self.with_conn(|conn| {
            let affected = conn.execute("DELETE FROM schedules WHERE id = ?1", params![id])?;
            if affected == 0 {
                return Err(AppError::NotFound("Jadwal tidak ditemukan".into()));
            }
            Ok(())
        })
    }

    pub fn copy_schedules_to_days(
        &self,
        req: CopySchedulesRequest,
    ) -> AppResult<CopySchedulesResponse> {
        validate_day(req.source_day)?;
        let mut unique_targets = Vec::new();
        for d in req.target_days {
            validate_day(d)?;
            if d != req.source_day && !unique_targets.contains(&d) {
                unique_targets.push(d);
            }
        }
        if unique_targets.is_empty() {
            return Err(AppError::BadRequest(
                "Pilih minimal 1 hari tujuan yang berbeda dari hari sumber".into(),
            ));
        }
        let replace = req.replace_existing.unwrap_or(false);

        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT time_hhmmss, label, audio_filename, is_enabled
                 FROM schedules
                 WHERE profile_id = ?1 AND day_of_week = ?2
                 ORDER BY time_hhmmss ASC",
            )?;
            let source_rows = stmt.query_map(params![req.profile_id, req.source_day], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i32>(3)?,
                ))
            })?;
            let mut items = Vec::new();
            for row in source_rows {
                items.push(row?);
            }
            drop(stmt);

            if items.is_empty() {
                return Err(AppError::BadRequest(
                    "Tidak ada jadwal pada hari sumber untuk disalin".into(),
                ));
            }

            conn.execute_batch("BEGIN IMMEDIATE;")?;
            let result: AppResult<usize> = (|| {
                let mut copied_count = 0usize;
                for &target_day in &unique_targets {
                    if replace {
                        conn.execute(
                            "DELETE FROM schedules WHERE profile_id = ?1 AND day_of_week = ?2",
                            params![req.profile_id, target_day],
                        )?;
                    }
                    for (time_hhmmss, label, audio_filename, is_enabled) in &items {
                        conn.execute(
                            "INSERT INTO schedules (profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                req.profile_id,
                                target_day,
                                time_hhmmss,
                                label,
                                audio_filename,
                                is_enabled
                            ],
                        )?;
                        copied_count += 1;
                    }
                }
                Ok(copied_count)
            })();

            match result {
                Ok(copied_count) => {
                    conn.execute_batch("COMMIT;")?;
                    Ok(CopySchedulesResponse {
                        copied_count,
                        target_days: unique_targets,
                    })
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    Err(e)
                }
            }
        })
    }

    pub fn export_schedule_backup(&self) -> AppResult<ScheduleBackupPayload> {
        let profiles = self.list_profiles()?;
        let all_schedules = self.list_schedules(None)?;

        let backup_profiles = profiles
            .into_iter()
            .map(|p| {
                let schedules = all_schedules
                    .iter()
                    .filter(|s| s.profile_id == p.id)
                    .map(|s| BackupScheduleItem {
                        day_of_week: s.day_of_week,
                        time_hhmmss: s.time_hhmmss.clone(),
                        label: s.label.clone(),
                        audio_filename: s.audio_filename.clone(),
                        is_enabled: s.is_enabled,
                    })
                    .collect();
                BackupProfileItem {
                    name: p.name,
                    is_active: p.is_active,
                    schedules,
                }
            })
            .collect();

        Ok(ScheduleBackupPayload {
            version: 1,
            exported_at: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            profiles: backup_profiles,
        })
    }

    pub fn restore_schedule_backup(
        &self,
        req: RestoreSchedulesRequest,
        available_audio: &HashSet<String>,
    ) -> AppResult<RestoreSchedulesResponse> {
        if req.backup.profiles.is_empty() {
            return Err(AppError::BadRequest(
                "File backup tidak memiliki profil jadwal".into(),
            ));
        }

        let mode = req
            .mode
            .as_deref()
            .unwrap_or("replace")
            .trim()
            .to_lowercase();
        if mode != "replace" && mode != "merge" {
            return Err(AppError::BadRequest(
                "Mode restore harus 'replace' atau 'merge'".into(),
            ));
        }
        let fallback_missing = req.fallback_missing_audio.unwrap_or(false);

        let mut seen_profile_names = HashSet::new();
        let mut normalized_profiles: Vec<BackupProfileItem> =
            Vec::with_capacity(req.backup.profiles.len());
        let mut missing_details: Vec<MissingAudioDetail> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        let mut fallback_warned_files: HashSet<String> = HashSet::new();

        for prof in &req.backup.profiles {
            let pname = prof.name.trim().to_string();
            if pname.is_empty() {
                return Err(AppError::BadRequest(
                    "Nama profil di file backup tidak boleh kosong".into(),
                ));
            }
            if !seen_profile_names.insert(pname.to_lowercase()) {
                return Err(AppError::BadRequest(format!(
                    "Nama profil duplikat di file backup: '{pname}'"
                )));
            }

            let mut norm_scheds = Vec::with_capacity(prof.schedules.len());
            for s in &prof.schedules {
                validate_day(s.day_of_week)?;
                let time_hhmmss = normalize_hhmmss(&s.time_hhmmss)?;
                let label = s.label.trim().to_string();
                if label.is_empty() {
                    return Err(AppError::BadRequest(format!(
                        "Ada jadwal dengan label kosong pada profil '{pname}'"
                    )));
                }
                let raw_audio = s.audio_filename.trim();
                let safe_audio = Path::new(raw_audio)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.to_string())
                    .filter(|n| !n.is_empty())
                    .ok_or_else(|| {
                        AppError::BadRequest(format!(
                            "Nama file audio tidak valid pada jadwal '{label}' ({pname})"
                        ))
                    })?;

                let final_audio = if available_audio.contains(&safe_audio) {
                    safe_audio
                } else if fallback_missing {
                    if !available_audio.contains("bell_default.wav") {
                        return Err(AppError::BadRequest(
                            "File audio hilang dan file fallback 'bell_default.wav' juga tidak ditemukan".into(),
                        ));
                    }
                    if fallback_warned_files.insert(safe_audio.clone()) {
                        warnings.push(format!(
                            "Audio '{safe_audio}' tidak ditemukan, diganti ke 'bell_default.wav'"
                        ));
                    }
                    "bell_default.wav".to_string()
                } else {
                    missing_details.push(MissingAudioDetail {
                        audio_filename: safe_audio,
                        profile_name: pname.clone(),
                        day_of_week: s.day_of_week,
                        time_hhmmss: time_hhmmss.clone(),
                        label: label.clone(),
                    });
                    continue;
                };

                norm_scheds.push(BackupScheduleItem {
                    day_of_week: s.day_of_week,
                    time_hhmmss,
                    label,
                    audio_filename: final_audio,
                    is_enabled: s.is_enabled,
                });
            }

            normalized_profiles.push(BackupProfileItem {
                name: pname,
                is_active: prof.is_active,
                schedules: norm_scheds,
            });
        }

        if !missing_details.is_empty() {
            let unique_missing: Vec<String> = {
                let mut set = Vec::new();
                for m in &missing_details {
                    if !set.contains(&m.audio_filename) {
                        set.push(m.audio_filename.clone());
                    }
                }
                set
            };
            return Err(AppError::MissingAudio {
                message: format!(
                    "{} file audio yang direferensikan jadwal tidak ditemukan di server: {}",
                    unique_missing.len(),
                    unique_missing.join(", ")
                ),
                missing_audio_files: missing_details,
            });
        }

        if mode == "replace" && !normalized_profiles.iter().any(|p| p.is_active) {
            if let Some(first) = normalized_profiles.first_mut() {
                first.is_active = true;
            }
        }

        self.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE;")?;
            let tx_res: AppResult<(usize, usize)> = (|| {
                let mut restored_profiles = 0usize;
                let mut restored_schedules = 0usize;

                if mode == "replace" {
                    conn.execute("DELETE FROM schedules", [])?;
                    conn.execute("DELETE FROM profiles", [])?;

                    let mut active_assigned = false;
                    for prof in &normalized_profiles {
                        let is_active = if prof.is_active && !active_assigned {
                            active_assigned = true;
                            1
                        } else {
                            0
                        };
                        conn.execute(
                            "INSERT INTO profiles (name, is_active) VALUES (?1, ?2)",
                            params![prof.name, is_active],
                        )?;
                        let pid = conn.last_insert_rowid();
                        restored_profiles += 1;

                        for s in &prof.schedules {
                            conn.execute(
                                "INSERT INTO schedules (profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                                params![
                                    pid,
                                    s.day_of_week,
                                    s.time_hhmmss,
                                    s.label,
                                    s.audio_filename,
                                    s.is_enabled as i32
                                ],
                            )?;
                            restored_schedules += 1;
                        }
                    }
                } else {
                    for prof in &normalized_profiles {
                        let existing_pid: Option<i64> = conn
                            .query_row(
                                "SELECT id FROM profiles WHERE LOWER(name) = LOWER(?1)",
                                params![prof.name],
                                |r| r.get(0),
                            )
                            .optional()?;

                        let pid = match existing_pid {
                            Some(id) => id,
                            None => {
                                conn.execute(
                                    "INSERT INTO profiles (name, is_active) VALUES (?1, 0)",
                                    params![prof.name],
                                )?;
                                restored_profiles += 1;
                                conn.last_insert_rowid()
                            }
                        };

                        for s in &prof.schedules {
                            conn.execute(
                                "INSERT INTO schedules (profile_id, day_of_week, time_hhmmss, label, audio_filename, is_enabled)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                                params![
                                    pid,
                                    s.day_of_week,
                                    s.time_hhmmss,
                                    s.label,
                                    s.audio_filename,
                                    s.is_enabled as i32
                                ],
                            )?;
                            restored_schedules += 1;
                        }
                    }
                }

                Ok((restored_profiles, restored_schedules))
            })();

            match tx_res {
                Ok((restored_profiles, restored_schedules)) => {
                    conn.execute_batch("COMMIT;")?;
                    Ok(RestoreSchedulesResponse {
                        restored_profiles,
                        restored_schedules,
                        warnings,
                    })
                }
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    Err(e)
                }
            }
        })
    }

    pub fn get_active_schedules_for_day(&self, day_of_week: i32) -> AppResult<Vec<Schedule>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT s.id, s.profile_id, s.day_of_week, s.time_hhmmss, s.label, s.audio_filename, s.is_enabled
                 FROM schedules s
                 INNER JOIN profiles p ON p.id = s.profile_id
                 WHERE p.is_active = 1 AND s.is_enabled = 1 AND s.day_of_week = ?1
                 ORDER BY s.time_hhmmss ASC",
            )?;
            let rows = stmt.query_map(params![day_of_week], row_to_schedule)?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            Ok(list)
        })
    }

    pub fn get_next_bell(&self) -> AppResult<Option<NextBellInfo>> {
        let now = Local::now();
        let today_dow = now.weekday().num_days_from_sunday() as i32; // 0=Sunday .. 6=Saturday
        let now_time = now.time();

        let all_active: Vec<Schedule> = self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT s.id, s.profile_id, s.day_of_week, s.time_hhmmss, s.label, s.audio_filename, s.is_enabled
                 FROM schedules s
                 INNER JOIN profiles p ON p.id = s.profile_id
                 WHERE p.is_active = 1 AND s.is_enabled = 1
                 ORDER BY s.day_of_week ASC, s.time_hhmmss ASC",
            )?;
            let rows = stmt.query_map([], row_to_schedule)?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            Ok(list)
        })?;

        let mut best: Option<NextBellInfo> = None;
        for sched in all_active {
            let Ok(sched_time) = NaiveTime::parse_from_str(&sched.time_hhmmss, "%H:%M:%S") else {
                continue;
            };
            let mut days_ahead = (sched.day_of_week - today_dow).rem_euclid(7) as i64;
            let time_diff = (sched_time - now_time).num_seconds();
            if days_ahead == 0 && time_diff < 0 {
                days_ahead = 7;
            }
            let seconds_until = days_ahead * 86_400 + time_diff;
            if best
                .as_ref()
                .map_or(true, |current| seconds_until < current.seconds_until)
            {
                best = Some(NextBellInfo {
                    schedule_id: sched.id,
                    label: sched.label,
                    time_hhmmss: sched.time_hhmmss,
                    audio_filename: sched.audio_filename,
                    day_of_week: sched.day_of_week,
                    seconds_until,
                });
            }
        }
        Ok(best)
    }

    // ---------- Paging Logs ----------

    pub fn insert_paging_log(&self, token_id: i64, owner_name_snapshot: &str) -> AppResult<i64> {
        let started_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO paging_logs (token_id, owner_name_snapshot, started_at, duration_seconds)
                 VALUES (?1, ?2, ?3, 0)",
                params![token_id, owner_name_snapshot, started_at],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    pub fn finish_paging_log(&self, log_id: i64, duration_seconds: i64) -> AppResult<()> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE paging_logs SET duration_seconds = ?1 WHERE id = ?2",
                params![duration_seconds.max(0), log_id],
            )?;
            Ok(())
        })
    }

    pub fn list_paging_logs(&self, limit: usize) -> AppResult<Vec<PagingLog>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, token_id, owner_name_snapshot, started_at, duration_seconds
                 FROM paging_logs
                 ORDER BY id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |r| {
                Ok(PagingLog {
                    id: r.get(0)?,
                    token_id: r.get(1)?,
                    owner_name_snapshot: r.get(2)?,
                    started_at: r.get(3)?,
                    duration_seconds: r.get(4)?,
                })
            })?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            Ok(list)
        })
    }

    // ---------- Settings ----------

    pub fn get_settings(&self) -> AppResult<AppSettings> {
        self.with_conn(|conn| {
            let mut settings = AppSettings::default();
            let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (k, v) = row?;
                match k.as_str() {
                    "school_name" => {
                        if !v.trim().is_empty() {
                            settings.school_name = v;
                        }
                    }
                    "school_logo" => {
                        settings.school_logo = v;
                    }
                    "domain_url" => {
                        settings.domain_url = v;
                    }
                    "master_volume" => {
                        if let Ok(parsed) = v.parse::<f32>() {
                            settings.master_volume = parsed.clamp(0.0, 2.0);
                        }
                    }
                    "master_muted" => {
                        settings.master_muted = v == "true" || v == "1";
                    }
                    "chime_enabled" => {
                        settings.chime_enabled = v == "true" || v == "1";
                    }
                    "start_minimized" => {
                        settings.start_minimized = v == "true" || v == "1";
                    }
                    "manual_bell_file" => {
                        if !v.trim().is_empty() {
                            settings.manual_bell_file = v;
                        }
                    }
                    "relay_port" => {
                        settings.relay_port = v;
                    }
                    "max_paging_seconds" => {
                        if let Ok(parsed) = v.parse::<u64>() {
                            settings.max_paging_seconds = parsed.clamp(10, 600);
                        }
                    }
                    "output_device" => {
                        settings.output_device = v;
                    }
                    _ => {}
                }
            }
            Ok(settings)
        })
    }

    pub fn update_settings(&self, req: UpdateSettingsRequest) -> AppResult<AppSettings> {
        self.with_conn(|conn| {
            let mut pairs: Vec<(&str, String)> = Vec::new();
            if let Some(name) = req.school_name {
                let cleaned = name.trim().to_string();
                if !cleaned.is_empty() {
                    pairs.push(("school_name", cleaned));
                }
            }
            if let Some(dom) = req.domain_url {
                pairs.push(("domain_url", dom.trim().trim_end_matches('/').to_string()));
            }
            if let Some(v) = req.master_volume {
                pairs.push(("master_volume", format!("{:.3}", v.clamp(0.0, 2.0))));
            }
            if let Some(m) = req.master_muted {
                pairs.push(("master_muted", m.to_string()));
            }
            if let Some(c) = req.chime_enabled {
                pairs.push(("chime_enabled", c.to_string()));
            }
            if let Some(sm) = req.start_minimized {
                pairs.push(("start_minimized", sm.to_string()));
            }
            if let Some(f) = req.manual_bell_file {
                if let Some(safe) = Path::new(f.trim())
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
                {
                    pairs.push(("manual_bell_file", safe));
                }
            }
            if let Some(p) = req.relay_port {
                pairs.push(("relay_port", p.trim().to_string()));
            }
            if let Some(s) = req.max_paging_seconds {
                pairs.push(("max_paging_seconds", s.clamp(10, 600).to_string()));
            }
            if let Some(d) = req.output_device {
                pairs.push(("output_device", d.trim().to_string()));
            }

            for (k, v) in pairs {
                conn.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![k, v],
                )?;
            }
            Ok(())
        })?;
        self.get_settings()
    }

    pub fn set_school_logo(&self, filename: &str) -> AppResult<AppSettings> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES ('school_logo', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![filename],
            )?;
            Ok(())
        })?;
        self.get_settings()
    }
}

fn row_to_token(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccessToken> {
    let role_str: String = r.get(3)?;
    let role = Role::from_str(&role_str).unwrap_or(Role::Guru);
    Ok(AccessToken {
        id: r.get(0)?,
        token_code: r.get(1)?,
        owner_name: r.get(2)?,
        role,
        is_active: r.get::<_, i32>(4)? != 0,
        created_at: r.get(5)?,
    })
}

fn row_to_schedule(r: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    Ok(Schedule {
        id: r.get(0)?,
        profile_id: r.get(1)?,
        day_of_week: r.get(2)?,
        time_hhmmss: r.get(3)?,
        label: r.get(4)?,
        audio_filename: r.get(5)?,
        is_enabled: r.get::<_, i32>(6)? != 0,
    })
}

fn generate_token_code(role: &Role) -> String {
    const CHARSET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::thread_rng();
    let suffix: String = (0..6)
        .map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char)
        .collect();
    let prefix = match role {
        Role::Admin => "ADM",
        Role::Guru => "GRU",
    };
    format!("{prefix}-{suffix}")
}

fn validate_day(day: i32) -> AppResult<()> {
    if !(0..=6).contains(&day) {
        return Err(AppError::BadRequest(
            "day_of_week harus bernilai 0 (Minggu) sampai 6 (Sabtu)".into(),
        ));
    }
    Ok(())
}

fn normalize_hhmmss(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if let Ok(t) = NaiveTime::parse_from_str(trimmed, "%H:%M:%S") {
        return Ok(t.format("%H:%M:%S").to_string());
    }
    if let Ok(t) = NaiveTime::parse_from_str(trimmed, "%H:%M") {
        return Ok(t.format("%H:%M:%S").to_string());
    }
    Err(AppError::BadRequest(
        "Format waktu harus HH:MM:SS atau HH:MM".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_update_and_copy_schedules() {
        let tmp = std::env::temp_dir().join("smartbell_test_db_copy.db");
        let _ = std::fs::remove_file(&tmp);
        let db = Database::open(&tmp).expect("open db");

        let profiles = db.list_profiles().expect("profiles");
        let reguler = profiles.iter().find(|p| p.name == "Reguler").unwrap();

        // Update first Monday schedule
        let monday_scheds = db
            .list_schedules(Some(reguler.id))
            .unwrap()
            .into_iter()
            .filter(|s| s.day_of_week == 1)
            .collect::<Vec<_>>();
        assert!(!monday_scheds.is_empty());

        let updated = db
            .update_schedule(
                monday_scheds[0].id,
                UpdateScheduleRequest {
                    day_of_week: None,
                    time_hhmmss: Some("07:15:00".into()),
                    label: Some("Upacara Senin".into()),
                    audio_filename: None,
                    is_enabled: Some(true),
                },
            )
            .expect("update schedule");
        assert_eq!(updated.time_hhmmss, "07:15:00");
        assert_eq!(updated.label, "Upacara Senin");

        // Copy Monday schedules to Saturday (6) with replace_existing = true
        let copy_res = db
            .copy_schedules_to_days(CopySchedulesRequest {
                profile_id: reguler.id,
                source_day: 1,
                target_days: vec![6],
                replace_existing: Some(true),
            })
            .expect("copy schedules");
        assert_eq!(copy_res.copied_count, monday_scheds.len());

        let sat_scheds = db
            .list_schedules(Some(reguler.id))
            .unwrap()
            .into_iter()
            .filter(|s| s.day_of_week == 6)
            .collect::<Vec<_>>();
        assert_eq!(sat_scheds.len(), monday_scheds.len());
        assert_eq!(sat_scheds[0].label, "Upacara Senin");

        // Export backup
        let mut backup = db.export_schedule_backup().expect("export backup");
        assert!(!backup.profiles.is_empty());

        // Add a schedule referencing a missing audio file and test strict restore failure
        backup.profiles[0].schedules.push(BackupScheduleItem {
            day_of_week: 2,
            time_hhmmss: "08:00:00".into(),
            label: "Bel Hilang".into(),
            audio_filename: "tidak_ada.mp3".into(),
            is_enabled: true,
        });

        let mut available = HashSet::new();
        available.insert("bell_default.wav".to_string());

        let err = db
            .restore_schedule_backup(
                RestoreSchedulesRequest {
                    backup: backup.clone(),
                    mode: Some("replace".into()),
                    fallback_missing_audio: Some(false),
                },
                &available,
            )
            .expect_err("should fail when audio is missing");
        match err {
            AppError::MissingAudio {
                missing_audio_files, ..
            } => {
                assert_eq!(missing_audio_files.len(), 1);
                assert_eq!(missing_audio_files[0].audio_filename, "tidak_ada.mp3");
            }
            other => panic!("unexpected error: {other}"),
        }

        // Restore with fallback_missing_audio = true should succeed with warning
        let res = db
            .restore_schedule_backup(
                RestoreSchedulesRequest {
                    backup,
                    mode: Some("replace".into()),
                    fallback_missing_audio: Some(true),
                },
                &available,
            )
            .expect("restore with fallback");
        assert_eq!(res.warnings.len(), 1);
        assert!(res.restored_schedules >= 1);

        let _ = std::fs::remove_file(&tmp);
    }
}
