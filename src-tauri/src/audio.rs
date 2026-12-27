use crate::error::{AppError, AppResult};
use crate::models::AudioDeviceInfo;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::{Decoder, Device, OutputStream, OutputStreamHandle, Sink, Source};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tracing::{error, info, warn};

pub const PAGING_SAMPLE_RATE: u32 = 24_000;
pub const PAGING_CHANNELS: u16 = 1;
/// 200ms jitter buffer at 24kHz mono (4800 i16 samples)
pub const JITTER_BUFFER_CAPACITY: usize = 4_800;
/// Start draining after ~150ms buffered (3600 samples), or immediately when stream ends
pub const JITTER_PREBUFFER_SAMPLES: usize = 3_600;

enum AudioCommand {
    PlayFile {
        path: PathBuf,
        waiter: Option<oneshot::Sender<Result<(), String>>>,
    },
    PlayTestTone {
        waiter: Option<oneshot::Sender<Result<(), String>>>,
    },
    AttachPaging {
        consumer: HeapCons<i16>,
        active: Arc<AtomicBool>,
    },
    StopBell,
    SetVolume {
        volume: f32,
        muted: bool,
    },
    SelectDevice {
        device_name: String,
        reply: oneshot::Sender<Result<String, String>>,
    },
}

#[derive(Clone)]
pub struct AudioEngine {
    cmd_tx: mpsc::Sender<AudioCommand>,
    paging_producer: Arc<Mutex<Option<HeapProd<i16>>>>,
    paging_active: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    current_device: Arc<Mutex<String>>,
}

impl AudioEngine {
    pub fn start(initial_device: String, initial_volume: f32, initial_muted: bool) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<AudioCommand>();
        let ready = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(None));
        let current_device = Arc::new(Mutex::new(String::new()));

        let ready_clone = ready.clone();
        let err_clone = last_error.clone();
        let dev_clone = current_device.clone();

        std::thread::Builder::new()
            .name("smartbell-audio-engine".to_string())
            .spawn(move || {
                audio_thread_loop(
                    cmd_rx,
                    initial_device,
                    initial_volume,
                    initial_muted,
                    ready_clone,
                    err_clone,
                    dev_clone,
                );
            })
            .expect("failed to spawn audio engine thread");

        Self {
            cmd_tx,
            paging_producer: Arc::new(Mutex::new(None)),
            paging_active: Arc::new(AtomicBool::new(false)),
            ready,
            last_error,
            current_device,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub fn current_device_name(&self) -> String {
        self.current_device
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
        let host = rodio::cpal::default_host();
        let default_name = host
            .default_output_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();

        let mut list = Vec::new();
        if let Ok(devices) = host.output_devices() {
            for dev in devices {
                if let Ok(name) = dev.name() {
                    list.push(AudioDeviceInfo {
                        is_default: name == default_name,
                        name,
                    });
                }
            }
        }
        list
    }

    pub async fn select_device(&self, device_name: String) -> AppResult<String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(AudioCommand::SelectDevice {
                device_name,
                reply: tx,
            })
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))?;
        rx.await
            .map_err(|_| AppError::Audio("Audio thread dropped reply".into()))?
            .map_err(AppError::Audio)
    }

    pub fn set_volume(&self, volume: f32, muted: bool) -> AppResult<()> {
        self.cmd_tx
            .send(AudioCommand::SetVolume { volume, muted })
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))
    }

    pub async fn play_file_and_wait(&self, path: &Path) -> AppResult<()> {
        if !path.exists() {
            return Err(AppError::NotFound(format!(
                "File audio tidak ditemukan: {}",
                path.display()
            )));
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(AudioCommand::PlayFile {
                path: path.to_path_buf(),
                waiter: Some(tx),
            })
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))?;
        rx.await
            .map_err(|_| AppError::Audio("Audio playback cancelled".into()))?
            .map_err(AppError::Audio)
    }

    pub fn play_file_detached(&self, path: &Path) -> AppResult<()> {
        if !path.exists() {
            return Err(AppError::NotFound(format!(
                "File audio tidak ditemukan: {}",
                path.display()
            )));
        }
        self.cmd_tx
            .send(AudioCommand::PlayFile {
                path: path.to_path_buf(),
                waiter: None,
            })
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))
    }

    pub async fn play_test_tone(&self) -> AppResult<()> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(AudioCommand::PlayTestTone { waiter: Some(tx) })
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))?;
        rx.await
            .map_err(|_| AppError::Audio("Test audio cancelled".into()))?
            .map_err(AppError::Audio)
    }

    pub fn stop_bell(&self) -> AppResult<()> {
        self.cmd_tx
            .send(AudioCommand::StopBell)
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))
    }

    pub fn start_paging_stream(&self) -> AppResult<()> {
        let rb = HeapRb::<i16>::new(JITTER_BUFFER_CAPACITY);
        let (prod, cons) = rb.split();

        self.paging_active.store(true, Ordering::Release);
        {
            let mut guard = self
                .paging_producer
                .lock()
                .map_err(|_| AppError::Audio("Paging producer lock poisoned".into()))?;
            *guard = Some(prod);
        }

        self.cmd_tx
            .send(AudioCommand::AttachPaging {
                consumer: cons,
                active: self.paging_active.clone(),
            })
            .map_err(|_| AppError::Audio("Audio thread unavailable".into()))
    }

    pub fn push_paging_pcm_le(&self, pcm_bytes: &[u8]) {
        if !self.paging_active.load(Ordering::Acquire) {
            return;
        }
        let sample_count = pcm_bytes.len() / 2;
        if sample_count == 0 {
            return;
        }
        let mut samples = Vec::with_capacity(sample_count);
        for chunk in pcm_bytes.chunks_exact(2) {
            samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        if let Ok(mut guard) = self.paging_producer.lock() {
            if let Some(prod) = guard.as_mut() {
                let written = prod.push_slice(&samples);
                if written < samples.len() {
                    // Buffer full due to burst; excess tail is dropped to keep latency bounded (~200ms)
                }
            }
        }
    }

    pub fn stop_paging_stream(&self) {
        self.paging_active.store(false, Ordering::Release);
        if let Ok(mut guard) = self.paging_producer.lock() {
            *guard = None;
        }
    }
}

struct AudioContext {
    _stream: OutputStream,
    stream_handle: OutputStreamHandle,
    bell_sink: Sink,
    paging_sink: Sink,
}

fn open_device_stream(
    requested_name: &str,
    volume: f32,
    muted: bool,
) -> Result<(AudioContext, String), String> {
    let host = rodio::cpal::default_host();
    let mut selected: Option<Device> = None;
    let mut chosen_name = String::new();

    if !requested_name.trim().is_empty() {
        if let Ok(devices) = host.output_devices() {
            for dev in devices {
                if let Ok(name) = dev.name() {
                    if name == requested_name {
                        chosen_name = name;
                        selected = Some(dev);
                        break;
                    }
                }
            }
        }
    }

    let device = match selected {
        Some(d) => d,
        None => {
            let def = host
                .default_output_device()
                .ok_or_else(|| "Tidak ada perangkat output audio (sound card) ditemukan".to_string())?;
            chosen_name = def.name().unwrap_or_else(|_| "Default Output".to_string());
            def
        }
    };

    let (stream, stream_handle) = OutputStream::try_from_device(&device)
        .map_err(|e| format!("Gagal membuka output stream '{chosen_name}': {e}"))?;

    let effective_vol = if muted { 0.0 } else { volume.clamp(0.0, 2.0) };

    let bell_sink = Sink::try_new(&stream_handle)
        .map_err(|e| format!("Gagal membuat bell sink: {e}"))?;
    bell_sink.set_volume(effective_vol);

    let paging_sink = Sink::try_new(&stream_handle)
        .map_err(|e| format!("Gagal membuat paging sink: {e}"))?;
    paging_sink.set_volume(effective_vol);

    Ok((
        AudioContext {
            _stream: stream,
            stream_handle,
            bell_sink,
            paging_sink,
        },
        chosen_name,
    ))
}

fn audio_thread_loop(
    cmd_rx: mpsc::Receiver<AudioCommand>,
    initial_device: String,
    mut current_volume: f32,
    mut current_muted: bool,
    ready: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    current_device: Arc<Mutex<String>>,
) {
    let mut ctx: Option<AudioContext> = None;
    let mut active_waiters: Vec<oneshot::Sender<Result<(), String>>> = Vec::new();

    match open_device_stream(&initial_device, current_volume, current_muted) {
        Ok((c, name)) => {
            info!("Audio engine initialized on device: {name}");
            if let Ok(mut g) = current_device.lock() {
                *g = name;
            }
            ready.store(true, Ordering::Release);
            ctx = Some(c);
        }
        Err(e) => {
            error!("Audio engine initialization failed: {e}");
            if let Ok(mut g) = last_error.lock() {
                *g = Some(e);
            }
            ready.store(false, Ordering::Release);
        }
    }

    loop {
        // Poll command channel with short timeout so we can resolve playback completion waiters
        match cmd_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(cmd) => match cmd {
                AudioCommand::PlayFile { path, waiter } => {
                    if let Some(c) = ctx.as_ref() {
                        match decode_file(&path) {
                            Ok(source) => {
                                c.bell_sink.append(source);
                                c.bell_sink.play();
                                if let Some(w) = waiter {
                                    active_waiters.push(w);
                                }
                            }
                            Err(e) => {
                                warn!("Failed to decode audio {}: {e}", path.display());
                                if let Some(w) = waiter {
                                    let _ = w.send(Err(e));
                                }
                            }
                        }
                    } else if let Some(w) = waiter {
                        let _ = w.send(Err("Audio engine tidak siap".to_string()));
                    }
                }
                AudioCommand::PlayTestTone { waiter } => {
                    if let Some(c) = ctx.as_ref() {
                        c.bell_sink.append(TestChimeSource::new());
                        c.bell_sink.play();
                        if let Some(w) = waiter {
                            active_waiters.push(w);
                        }
                    } else if let Some(w) = waiter {
                        let _ = w.send(Err("Audio engine tidak siap".to_string()));
                    }
                }
                AudioCommand::AttachPaging { consumer, active } => {
                    if let Some(c) = ctx.as_mut() {
                        c.paging_sink.stop();
                        if let Ok(new_sink) = Sink::try_new(&c.stream_handle) {
                            c.paging_sink = new_sink;
                        }
                        let eff = if current_muted { 0.0 } else { current_volume };
                        c.paging_sink.set_volume(eff);
                        c.paging_sink.append(PagingStreamSource::new(consumer, active));
                        c.paging_sink.play();
                    }
                }
                AudioCommand::StopBell => {
                    if let Some(c) = ctx.as_ref() {
                        c.bell_sink.stop();
                        for w in active_waiters.drain(..) {
                            let _ = w.send(Ok(()));
                        }
                    }
                }
                AudioCommand::SetVolume { volume, muted } => {
                    current_volume = volume.clamp(0.0, 2.0);
                    current_muted = muted;
                    let eff = if current_muted { 0.0 } else { current_volume };
                    if let Some(c) = ctx.as_ref() {
                        c.bell_sink.set_volume(eff);
                        c.paging_sink.set_volume(eff);
                    }
                }
                AudioCommand::SelectDevice { device_name, reply } => {
                    // Drop old stream before opening new one
                    ctx = None;
                    for w in active_waiters.drain(..) {
                        let _ = w.send(Err("Perangkat audio diganti".to_string()));
                    }
                    match open_device_stream(&device_name, current_volume, current_muted) {
                        Ok((new_ctx, resolved_name)) => {
                            ctx = Some(new_ctx);
                            if let Ok(mut g) = current_device.lock() {
                                *g = resolved_name.clone();
                            }
                            if let Ok(mut g) = last_error.lock() {
                                *g = None;
                            }
                            ready.store(true, Ordering::Release);
                            let _ = reply.send(Ok(resolved_name));
                        }
                        Err(e) => {
                            if let Ok(mut g) = last_error.lock() {
                                *g = Some(e.clone());
                            }
                            ready.store(false, Ordering::Release);
                            let _ = reply.send(Err(e));
                        }
                    }
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if let Some(c) = ctx.as_ref() {
            if !active_waiters.is_empty() && c.bell_sink.empty() {
                for w in active_waiters.drain(..) {
                    let _ = w.send(Ok(()));
                }
            }
        }
    }
}

fn decode_file(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    let file = File::open(path).map_err(|e| format!("Gagal membuka file: {e}"))?;
    Decoder::new(BufReader::new(file)).map_err(|e| format!("Format audio tidak didukung: {e}"))
}

/// Custom Rodio Source pulling 24kHz mono 16-bit PCM from lock-free ringbuf
/// with pre-buffering (~150ms) and smooth underrun decay to prevent clicks.
pub struct PagingStreamSource {
    consumer: HeapCons<i16>,
    active: Arc<AtomicBool>,
    buffering: bool,
    last_sample: f32,
}

impl PagingStreamSource {
    pub fn new(consumer: HeapCons<i16>, active: Arc<AtomicBool>) -> Self {
        Self {
            consumer,
            active,
            buffering: true,
            last_sample: 0.0,
        }
    }
}

impl Iterator for PagingStreamSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let is_active = self.active.load(Ordering::Acquire);

        if self.buffering {
            if self.consumer.occupied_len() >= JITTER_PREBUFFER_SAMPLES || !is_active {
                self.buffering = false;
            } else {
                return Some(0.0);
            }
        }

        if let Some(sample_i16) = self.consumer.try_pop() {
            let s = (sample_i16 as f32) / 32768.0;
            self.last_sample = s;
            return Some(s);
        }

        if is_active {
            // Brief network jitter underrun: hold stream open with gentle decay toward silence
            self.last_sample *= 0.96;
            Some(self.last_sample)
        } else {
            None
        }
    }
}

impl Source for PagingStreamSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        PAGING_CHANNELS
    }

    fn sample_rate(&self) -> u32 {
        PAGING_SAMPLE_RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Built-in pleasant 2-tone chime for "Test Audio" button
struct TestChimeSource {
    sample_rate: u32,
    sample_idx: u64,
    total_samples: u64,
}

impl TestChimeSource {
    fn new() -> Self {
        let sample_rate = 44_100;
        let total_samples = sample_rate as u64; // 1.0 second
        Self {
            sample_rate,
            sample_idx: 0,
            total_samples,
        }
    }
}

impl Iterator for TestChimeSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.sample_idx >= self.total_samples {
            return None;
        }
        let t = self.sample_idx as f32 / self.sample_rate as f32;
        self.sample_idx += 1;

        let freq = if t < 0.35 { 587.33 } else { 880.0 };
        let local_t = if t < 0.35 { t } else { t - 0.35 };
        let env = (local_t / 0.015).min(1.0) * (-local_t * 5.0).exp();
        let val = 0.35 * env * (2.0 * std::f32::consts::PI * freq * t).sin();
        Some(val)
    }
}

impl Source for TestChimeSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }
}
