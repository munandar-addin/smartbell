use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{info, warn};

#[derive(Clone)]
pub struct RelayController {
    port_name: Arc<Mutex<String>>,
    active_holds: Arc<AtomicUsize>,
    is_on: Arc<AtomicBool>,
}

impl RelayController {
    pub fn new(initial_port: String) -> Self {
        Self {
            port_name: Arc::new(Mutex::new(initial_port)),
            active_holds: Arc::new(AtomicUsize::new(0)),
            is_on: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_port(&self, port: String) {
        if let Ok(mut guard) = self.port_name.lock() {
            *guard = port.trim().to_string();
        }
    }

    pub fn get_port(&self) -> String {
        self.port_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn is_active(&self) -> bool {
        self.is_on.load(Ordering::Acquire)
    }

    pub fn list_available_ports() -> Vec<String> {
        match serialport::available_ports() {
            Ok(ports) => ports.into_iter().map(|p| p.port_name).collect(),
            Err(e) => {
                warn!("Failed to enumerate serial ports: {e}");
                Vec::new()
            }
        }
    }

    /// Acquires the relay hold and ensures the amplifier has warmed up for 2 seconds
    /// if the relay transitions from OFF -> ON and a serial port is configured.
    pub async fn acquire_with_warmup(&self) -> RelayGuard {
        let port = self.get_port();
        let prev = self.active_holds.fetch_add(1, Ordering::AcqRel);
        if prev == 0 && !port.is_empty() {
            let port_clone = port.clone();
            let _ = tokio::task::spawn_blocking(move || send_relay_state(&port_clone, true)).await;
            self.is_on.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        RelayGuard {
            controller: self.clone(),
        }
    }

    /// Pre-warms relay without blocking (used by scheduler 2s before bell time).
    pub fn prewarm_now(&self) {
        let port = self.get_port();
        if port.is_empty() {
            return;
        }
        if !self.is_on.load(Ordering::Acquire) {
            let port_clone = port.clone();
            self.is_on.store(true, Ordering::Release);
            std::thread::spawn(move || {
                send_relay_state(&port_clone, true);
            });
        }
    }

    /// Acquires a hold assuming relay may already be pre-warmed (no 2s sleep if already ON).
    pub async fn acquire_or_warmup(&self) -> RelayGuard {
        let port = self.get_port();
        let prev = self.active_holds.fetch_add(1, Ordering::AcqRel);
        if prev == 0 && !port.is_empty() && !self.is_on.load(Ordering::Acquire) {
            let port_clone = port.clone();
            let _ = tokio::task::spawn_blocking(move || send_relay_state(&port_clone, true)).await;
            self.is_on.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        RelayGuard {
            controller: self.clone(),
        }
    }

    pub async fn test_pulse(&self) -> Result<(), String> {
        let port = self.get_port();
        if port.is_empty() {
            return Err("Port USB Relay belum dikonfigurasi".to_string());
        }
        let port_on = port.clone();
        tokio::task::spawn_blocking(move || send_relay_state(&port_on, true))
            .await
            .map_err(|e| e.to_string())?;
        self.is_on.store(true, Ordering::Release);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        if self.active_holds.load(Ordering::Acquire) == 0 {
            let port_off = port;
            tokio::task::spawn_blocking(move || send_relay_state(&port_off, false))
                .await
                .map_err(|e| e.to_string())?;
            self.is_on.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn release_hold(&self) {
        let prev = self.active_holds.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            self.active_holds.store(0, Ordering::Release);
            let port = self.get_port();
            if !port.is_empty() {
                self.is_on.store(false, Ordering::Release);
                std::thread::spawn(move || {
                    send_relay_state(&port, false);
                });
            } else {
                self.is_on.store(false, Ordering::Release);
            }
        }
    }
}

pub struct RelayGuard {
    controller: RelayController,
}

impl Drop for RelayGuard {
    fn drop(&mut self) {
        self.controller.release_hold();
    }
}

fn send_relay_state(port_name: &str, on: bool) {
    match serialport::new(port_name, 9600)
        .timeout(Duration::from_millis(500))
        .open()
    {
        Ok(mut port) => {
            // Support DTR/RTS hardware control relays
            let _ = port.write_data_terminal_ready(on);
            let _ = port.write_request_to_send(on);
            // Support common LCUS / CH340 USB relay serial protocol
            let cmd: [u8; 4] = if on {
                [0xA0, 0x01, 0x01, 0xA2]
            } else {
                [0xA0, 0x01, 0x00, 0xA1]
            };
            let _ = port.write_all(&cmd);
            let _ = port.flush();
            info!("Serial relay '{}' set to {}", port_name, if on { "ON" } else { "OFF" });
        }
        Err(e) => {
            warn!("Failed to open serial relay port '{}': {e}", port_name);
        }
    }
}
