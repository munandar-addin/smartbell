# SmartBell & Live Paging System

Aplikasi desktop lintas platform (**Windows & Linux**) berbasis **Rust + Tauri v2** dengan arsitektur hibrida:
- **Desktop Daemon (`src-tauri`)**: Audio Engine (`cpal` + `rodio` + `ringbuf` SPSC 200ms jitter buffer), SQLite lokal (`rusqlite` bundled), Scheduler presisi 1 detik, System Tray, Autostart, dan kontrol opsional USB Serial Relay (`serialport`).
- **Embedded Web & WebSocket Server (`axum` + `rust-embed`)**: Berjalan di `http://127.0.0.1:8080` untuk diekspos aman via **Cloudflare Tunnel (`cloudflared`)** ke HP guru dan admin.

## Token Akses Default (Seeder Awal)
Saat database `smartbell.db` pertama kali dibuat, sistem otomatis membuat:
- **Admin:** `ADMIN-2026` (Pemilik: *Administrator*)
- **Guru:** `GURU-01` (Pemilik: *Guru Piket*)

Anda dapat melihat, membuat, menonaktifkan (*revoke*), atau menghapus token langsung dari Desktop Dashboard maupun Web UI (role `admin`).

## Menjalankan & Build

### Prasyarat
- **Rust & Cargo** (`rustup.rs`)
- **Node.js / npm** (untuk `@tauri-apps/cli`)
- **Linux (Ubuntu/Debian)**: `libwebkit2gtk-4.1-dev libgtk-3-dev libasound2-dev libudev-dev pkg-config`
- **Windows**: Microsoft Edge WebView2 + Visual Studio C++ Build Tools

### Mode Development
```bash
npm install
npm run dev
```

### Build Production Installer
```bash
npm run build
```

### Ekspos ke HP via Cloudflare Tunnel
Jalankan `cloudflared` di mesin server yang menjalankan SmartBell:
```bash
cloudflared tunnel --url http://127.0.0.1:8080
```
Atau gunakan Named Tunnel untuk domain sekolah Anda (mis. `https://bel.sekolah.sch.id` $\rightarrow$ `http://127.0.0.1:8080`). Karena terminasi TLS ditangani oleh Cloudflare, mikrofon browser HP (`getUserMedia` + `AudioWorklet`) dapat berjalan langsung via HTTPS/WSS.
