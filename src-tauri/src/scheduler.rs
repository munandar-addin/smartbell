use crate::state::AppState;
use chrono::{Datelike, Duration as ChronoDuration, Local};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tracing::{info, warn};

pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        let mut fired_keys: HashSet<String> = HashSet::new();
        let mut last_date = Local::now().date_naive();

        info!("Bell scheduler started (1-second precision)");

        loop {
            // Align closely to the next whole second boundary
            let now = Local::now();
            let millis_to_next_sec = 1000 - (now.timestamp_subsec_millis() % 1000);
            tokio::time::sleep(Duration::from_millis(millis_to_next_sec as u64)).await;

            let tick = Local::now();
            let today = tick.date_naive();
            if today != last_date {
                fired_keys.clear();
                last_date = today;
            }

            // 1. Pre-warm USB Relay 2 seconds ahead of upcoming scheduled bell
            let lookahead = tick + ChronoDuration::seconds(2);
            let lookahead_dow = lookahead.weekday().num_days_from_sunday() as i32;
            let lookahead_hhmmss = lookahead.format("%H:%M:%S").to_string();
            if let Ok(upcoming) = state.db.get_active_schedules_for_day(lookahead_dow) {
                if upcoming.iter().any(|s| s.time_hhmmss == lookahead_hhmmss) {
                    state.relay.prewarm_now();
                }
            }

            // 2. Check schedules matching the current second
            let dow = tick.weekday().num_days_from_sunday() as i32;
            let hhmmss = tick.format("%H:%M:%S").to_string();
            let date_str = today.format("%Y-%m-%d").to_string();

            let Ok(schedules) = state.db.get_active_schedules_for_day(dow) else {
                continue;
            };

            for sched in schedules {
                if sched.time_hhmmss != hhmmss {
                    continue;
                }
                let trigger_key = format!("{date_str}:{}:{}", sched.id, sched.time_hhmmss);
                if fired_keys.contains(&trigger_key) {
                    continue;
                }
                fired_keys.insert(trigger_key);

                let state_clone = state.clone();
                let label = sched.label.clone();
                let filename = sched.audio_filename.clone();

                tokio::spawn(async move {
                    // Audio Priority: wait if live paging is currently active
                    {
                        let mut waited = false;
                        while state_clone.active_speaker.read().await.is_some() {
                            if !waited {
                                info!(
                                    "Scheduled bell '{}' deferred because live paging is active",
                                    label
                                );
                                state_clone
                                    .deferred_bell_pending
                                    .store(true, Ordering::Release);
                                waited = true;
                            }
                            state_clone.paging_finished_notify.notified().await;
                        }
                        if waited {
                            state_clone
                                .deferred_bell_pending
                                .store(false, Ordering::Release);
                            // Small pause after chime_end before ringing deferred bell
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                    }

                    match state_clone.resolve_audio_path(&filename) {
                        Ok(path) => {
                            info!("Triggering scheduled bell: '{}' ({})", label, filename);
                            let _guard = state_clone.relay.acquire_or_warmup().await;
                            if let Err(e) = state_clone.audio.play_file_and_wait(&path).await {
                                warn!("Failed to play scheduled bell '{}': {e}", filename);
                            }
                        }
                        Err(e) => {
                            warn!("Invalid scheduled bell filename '{}': {e}", filename);
                        }
                    }
                });
            }
        }
    });
}
