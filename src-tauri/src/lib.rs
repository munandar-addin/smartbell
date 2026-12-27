pub mod audio;
pub mod db;
pub mod error;
pub mod models;
pub mod relay;
pub mod scheduler;
pub mod server;
pub mod state;

use audio::AudioEngine;
use models::{
    AppSettings, AudioDeviceInfo, AudioFileInfo, BrandingInfo, PagingLog, Profile, Schedule,
    SystemStatus, UpdateSettingsRequest,
};
use relay::RelayController;
use state::AppState;
use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, State, WindowEvent,
};
use tauri_plugin_autostart::ManagerExt;
use tracing::{error, info, warn};

#[tauri::command]
async fn get_system_status(state: State<'_, AppState>) -> Result<SystemStatus, String> {
    state.get_system_status().await.map_err(Into::into)
}

#[tauri::command]
fn get_branding(state: State<'_, AppState>) -> Result<BrandingInfo, String> {
    state.get_branding(true).map_err(Into::into)
}

#[tauri::command]
fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    AudioEngine::list_output_devices()
}

#[tauri::command]
async fn select_audio_device(
    state: State<'_, AppState>,
    device_name: String,
) -> Result<String, String> {
    let resolved = state
        .audio
        .select_device(device_name.clone())
        .await
        .map_err(|e| e.to_string())?;
    state
        .db
        .update_settings(UpdateSettingsRequest {
            school_name: None,
            domain_url: None,
            master_volume: None,
            master_muted: None,
            chime_enabled: None,
            start_minimized: None,
            manual_bell_file: None,
            relay_port: None,
            max_paging_seconds: None,
            output_device: Some(resolved.clone()),
        })
        .map_err(|e| e.to_string())?;
    Ok(resolved)
}

#[tauri::command]
async fn test_audio(state: State<'_, AppState>) -> Result<(), String> {
    let _guard = state.relay.acquire_with_warmup().await;
    state
        .audio
        .play_test_tone()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn stop_bell(state: State<'_, AppState>) -> Result<(), String> {
    state.audio.stop_bell().map_err(|e| e.to_string())
}

#[tauri::command]
fn update_settings(
    state: State<'_, AppState>,
    req: UpdateSettingsRequest,
) -> Result<AppSettings, String> {
    let updated = state.db.update_settings(req).map_err(|e| e.to_string())?;
    state
        .audio
        .set_volume(updated.master_volume, updated.master_muted)
        .map_err(|e| e.to_string())?;
    state.relay.set_port(updated.relay_port.clone());
    Ok(updated)
}

#[tauri::command]
fn list_serial_ports() -> Vec<String> {
    RelayController::list_available_ports()
}

#[tauri::command]
async fn test_relay(state: State<'_, AppState>) -> Result<(), String> {
    state.relay.test_pulse().await
}

#[tauri::command]
fn list_profiles(state: State<'_, AppState>) -> Result<Vec<Profile>, String> {
    state.db.list_profiles().map_err(|e| e.to_string())
}

#[tauri::command]
fn activate_profile(state: State<'_, AppState>, id: i64) -> Result<Profile, String> {
    state.db.activate_profile(id).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_schedules(
    state: State<'_, AppState>,
    profile_id: Option<i64>,
) -> Result<Vec<Schedule>, String> {
    state
        .db
        .list_schedules(profile_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_audio_files(state: State<'_, AppState>) -> Result<Vec<AudioFileInfo>, String> {
    state.list_audio_files().map_err(|e| e.to_string())
}

#[tauri::command]
async fn play_manual_bell(
    state: State<'_, AppState>,
    filename: Option<String>,
) -> Result<(), String> {
    let target = filename
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| {
            state
                .db
                .get_settings()
                .map(|s| s.manual_bell_file)
                .ok()
                .filter(|f| !f.trim().is_empty())
                .unwrap_or_else(|| "bell_default.wav".to_string())
        });
    state
        .trigger_manual_bell(&target)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_recent_logs(state: State<'_, AppState>) -> Result<Vec<PagingLog>, String> {
    state.db.list_paging_logs(10).map_err(|e| e.to_string())
}

#[tauri::command]
fn is_autostart_enabled(app: AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_autostart_enabled(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let mgr = app.autolaunch();
    if enabled {
        mgr.enable().map_err(|e| e.to_string())?;
    } else {
        mgr.disable().map_err(|e| e.to_string())?;
    }
    mgr.is_enabled().map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "smartbell_lib=info,tower_http=warn".into()),
        )
        .init();

    tauri::Builder::default()
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .args(["--minimized"])
                .build(),
        )
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join("smartbell_data"));

            let app_state = AppState::initialize(data_dir)
                .map_err(|e| format!("Gagal menginisialisasi SmartBell state: {e}"))?;

            let bg_state = app_state.clone();
            tauri::async_runtime::spawn(async move {
                scheduler::spawn_scheduler(bg_state.clone());
                server::spawn_web_server(bg_state);
            });

            app.manage(app_state);

            // System Tray setup
            let show_item =
                MenuItemBuilder::with_id("show", "Buka Dashboard").build(app)?;
            let manual_bell_item =
                MenuItemBuilder::with_id("manual_bell", "Bunyikan Bel Manual").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Keluar").build(app)?;

            let tray_menu = MenuBuilder::new(app)
                .items(&[&show_item, &manual_bell_item, &quit_item])
                .build()?;

            let mut tray_builder = TrayIconBuilder::with_id("smartbell-tray")
                .menu(&tray_menu)
                .tooltip("SmartBell & Live Paging System")
                .show_menu_on_right_click(true)
                .on_menu_event(|app_handle, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                    "manual_bell" => {
                        let st = app_handle.state::<AppState>().inner().clone();
                        tauri::async_runtime::spawn(async move {
                            let configured = st
                                .db
                                .get_settings()
                                .map(|s| s.manual_bell_file)
                                .ok()
                                .filter(|f| !f.trim().is_empty())
                                .unwrap_or_else(|| "bell_default.wav".to_string());
                            let target = match st.resolve_audio_path(&configured) {
                                Ok(p) if p.exists() => configured,
                                _ => {
                                    warn!(
                                        "Audio bel manual '{}' tidak ditemukan, fallback ke bell_default.wav",
                                        configured
                                    );
                                    "bell_default.wav".to_string()
                                }
                            };
                            if let Err(e) = st.trigger_manual_bell(&target).await {
                                error!("Tray manual bell error: {e}");
                            }
                        });
                    }
                    "quit" => {
                        info!("SmartBell exiting via system tray menu");
                        app_handle.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app_handle = tray.app_handle();
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }

            tray_builder.build(app)?;

            if std::env::args().any(|a| a == "--minimized") {
                let start_minimized = app
                    .state::<AppState>()
                    .db
                    .get_settings()
                    .map(|s| s.start_minimized)
                    .unwrap_or(false);
                if start_minimized {
                    if let Some(win) = app.get_webview_window("main") {
                        let _ = win.hide();
                    }
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_system_status,
            get_branding,
            list_audio_devices,
            select_audio_device,
            test_audio,
            stop_bell,
            update_settings,
            list_serial_ports,
            test_relay,
            list_profiles,
            activate_profile,
            list_schedules,
            list_audio_files,
            play_manual_bell,
            list_recent_logs,
            is_autostart_enabled,
            set_autostart_enabled,
        ])
        .run(tauri::generate_context!())
        .expect("error while running SmartBell Tauri application");
}
