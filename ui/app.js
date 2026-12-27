(() => {
  const { invoke } = window.__TAURI__.core;
  const $ = (id) => document.getElementById(id);
  const DAYS = ["Minggu", "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu"];
  const THEME_KEY = "smartbell_desktop_theme";
  const DEFAULT_BELL_SVG = `
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
      <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9"/>
      <path d="M13.73 21a2 2 0 0 1-3.46 0"/>
    </svg>
  `;

  const SUN_ICON_SVG = `
    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
      <circle cx="12" cy="12" r="4"/>
      <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/>
    </svg>
  `;
  const MOON_ICON_SVG = `
    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
      <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"/>
    </svg>
  `;

  let isMuted = false;
  let isAutostartEnabled = false;
  let startMinimizedSetting = false;

  function syncStartMinimizedUi() {
    const chk = $("chk-start-minimized");
    const lbl = $("lbl-start-minimized");
    chk.disabled = !isAutostartEnabled;
    lbl.classList.toggle("disabled", !isAutostartEnabled);
    chk.checked = Boolean(isAutostartEnabled && startMinimizedSetting);
  }

  function applyTheme(theme) {
    const t = theme === "light" ? "light" : "dark";
    document.documentElement.setAttribute("data-theme", t);
    localStorage.setItem(THEME_KEY, t);
    $("desktop-theme-icon").innerHTML = t === "dark" ? SUN_ICON_SVG : MOON_ICON_SVG;
    $("desktop-theme-text").textContent = t === "dark" ? "Terang" : "Gelap";
  }

  $("desktop-theme-btn").onclick = () => {
    const cur = document.documentElement.getAttribute("data-theme") || "dark";
    applyTheme(cur === "dark" ? "light" : "dark");
  };

  function toast(msg, type = "ok") {
    const el = document.createElement("div");
    el.className = `toast ${type}`;
    el.textContent = msg;
    $("toast-box").appendChild(el);
    setTimeout(() => el.remove(), 3000);
  }

  function updateClock() {
    const now = new Date();
    $("clock-time").textContent = now.toLocaleTimeString("id-ID", { hour12: false });
    $("clock-date").textContent = now.toLocaleDateString("id-ID", {
      weekday: "long",
      day: "numeric",
      month: "long",
      year: "numeric",
    });
  }

  function formatDuration(sec) {
    if (sec < 60) return `${sec} detik`;
    const h = Math.floor(sec / 3600);
    const m = Math.floor((sec % 3600) / 60);
    const s = sec % 60;
    if (h > 0) return `${h} jam ${m} menit`;
    return `${m} menit ${s} detik`;
  }

  async function refreshBranding() {
    try {
      const b = await invoke("get_branding");
      const name = b.school_name || "SmartBell Sekolah";
      $("desktop-school-name").textContent = name;
      document.title = name;
      if (b.has_logo && b.logo_data_url) {
        $("desktop-brand-logo").innerHTML = `<img src="${b.logo_data_url}" alt="Logo Sekolah" />`;
      } else {
        $("desktop-brand-logo").innerHTML = DEFAULT_BELL_SVG;
      }
    } catch {}
  }

  async function refreshStatus() {
    try {
      const st = await invoke("get_system_status");

      if (st.audio_engine_ready) {
        $("stat-audio").textContent = "Siap";
        $("stat-audio").className = "stat-value ok";
        $("stat-audio-dev").textContent = st.current_output_device || "Perangkat bawaan sistem";
      } else {
        $("stat-audio").textContent = "Gangguan";
        $("stat-audio").className = "stat-value err";
        $("stat-audio-dev").textContent = st.audio_engine_error || "Perangkat tidak tersedia";
      }

      const domainUrl = (st.settings && st.settings.domain_url) ? st.settings.domain_url.trim() : "";
      $("stat-web").textContent = domainUrl || "Belum diatur";
      $("stat-web").className = "stat-value";
      if (st.web_server_running) {
        $("stat-web-sub").textContent = `Server lokal aktif · ${st.web_server_addr}`;
        $("stat-web-sub").className = "stat-sub is-ok";
      } else {
        $("stat-web-sub").textContent = "Server lokal tidak aktif";
        $("stat-web-sub").className = "stat-sub is-err";
      }

      const profName = st.active_profile ? st.active_profile.name : "Tanpa profil";
      if (st.next_bell) {
        $("stat-next-bell").textContent = `${st.next_bell.time_hhmmss}`;
        $("stat-next-bell").className = "stat-value stat-value-accent";
        $("stat-next-sub").textContent = `${profName} · ${st.next_bell.label} · ${formatDuration(st.next_bell.seconds_until)}`;
      } else {
        $("stat-next-bell").textContent = "Tidak ada";
        $("stat-next-bell").className = "stat-value";
        $("stat-next-sub").textContent = `Profil ${profName}`;
      }

      const pagingCard = $("paging-stat-card");
      if (st.active_speaker) {
        pagingCard.classList.add("on-air");
        $("stat-paging").textContent = st.active_speaker.owner_name;
        $("stat-paging").className = "stat-value live";
        $("stat-paging-sub").textContent = st.deferred_bell_pending
          ? "Bel terjadwal menunggu pengumuman selesai"
          : `Mengudara sejak ${st.active_speaker.started_at}`;
      } else {
        pagingCard.classList.remove("on-air");
        $("stat-paging").textContent = "Siaga";
        $("stat-paging").className = "stat-value";
        $("stat-paging-sub").textContent = st.relay_active
          ? "Relay amplifier menyala"
          : "Saluran kosong";
      }

      isMuted = st.settings.master_muted;
      $("btn-mute").textContent = isMuted ? "Bunyikan" : "Bisukan";
      $("btn-mute").className = isMuted ? "btn btn-danger btn-sm" : "btn btn-secondary btn-sm";
      const pct = Math.round(st.settings.master_volume * 100);
      $("slider-volume").value = pct;
      $("volume-pct").textContent = `${pct}%`;
      $("chk-chime").checked = st.settings.chime_enabled;
      startMinimizedSetting = Boolean(st.settings.start_minimized);
      syncStartMinimizedUi();
    } catch (e) {
      console.error(e);
    }
  }

  async function loadDevicesAndPorts() {
    try {
      const [devices, ports, st] = await Promise.all([
        invoke("list_audio_devices"),
        invoke("list_serial_ports"),
        invoke("get_system_status"),
      ]);

      const devSel = $("select-device");
      devSel.innerHTML = "";
      for (const d of devices) {
        const opt = document.createElement("option");
        opt.value = d.name;
        opt.textContent = d.is_default ? `${d.name} — Utama` : d.name;
        if (d.name === st.current_output_device) opt.selected = true;
        devSel.appendChild(opt);
      }

      const relaySel = $("select-relay");
      relaySel.innerHTML = '<option value="">Tidak aktif</option>';
      for (const p of ports) {
        const opt = document.createElement("option");
        opt.value = p;
        opt.textContent = p;
        if (p === st.settings.relay_port) opt.selected = true;
        relaySel.appendChild(opt);
      }
    } catch (e) {
      toast(String(e), "err");
    }
  }

  async function loadProfilesAndAudio() {
    const [profiles, files, st] = await Promise.all([
      invoke("list_profiles"),
      invoke("list_audio_files"),
      invoke("get_system_status"),
    ]);

    const profSel = $("select-profile");
    profSel.innerHTML = "";
    for (const p of profiles) {
      const opt = document.createElement("option");
      opt.value = p.id;
      opt.textContent = p.name;
      if (p.is_active) opt.selected = true;
      profSel.appendChild(opt);
    }

    const savedManual = st.settings && st.settings.manual_bell_file
      ? st.settings.manual_bell_file
      : "bell_default.wav";
    const hasSavedManual = files.some((f) => f.filename === savedManual);
    const preferredManual = hasSavedManual ? savedManual : "bell_default.wav";

    const fileSel = $("select-manual-file");
    fileSel.innerHTML = "";
    for (const f of files) {
      const opt = document.createElement("option");
      opt.value = f.filename;
      opt.textContent = f.filename;
      if (f.filename === preferredManual) opt.selected = true;
      fileSel.appendChild(opt);
    }
  }

  async function loadTodaySchedules() {
    const box = $("desktop-today-schedules");
    const meta = $("today-schedule-meta");
    try {
      const st = await invoke("get_system_status");
      const todayDow = new Date().getDay();
      const dayName = DAYS[todayDow];
      const activeProfile = st.active_profile;

      if (!activeProfile) {
        meta.textContent = `${dayName} · Tanpa profil`;
        box.innerHTML = '<div class="row-sub">Belum ada profil jadwal aktif</div>';
        return;
      }

      meta.textContent = `${dayName} · ${activeProfile.name}`;
      const schedules = await invoke("list_schedules", { profileId: activeProfile.id });
      const todaySchedules = schedules.filter((s) => s.day_of_week === todayDow);

      box.innerHTML = "";
      if (todaySchedules.length === 0) {
        box.innerHTML = '<div class="row-sub">Tidak ada jadwal untuk hari ini</div>';
        return;
      }

      for (const s of todaySchedules) {
        const row = document.createElement("div");
        row.className = s.is_enabled ? "row-item" : "row-item is-disabled";

        const main = document.createElement("div");
        main.className = "row-main";

        const title = document.createElement("div");
        title.className = "row-title";
        const timeSpan = document.createElement("span");
        timeSpan.className = "row-time";
        timeSpan.textContent = s.time_hhmmss;
        title.appendChild(timeSpan);
        title.appendChild(document.createTextNode(s.label));

        const sub = document.createElement("div");
        sub.className = "row-sub";
        sub.textContent = s.audio_filename;

        main.appendChild(title);
        main.appendChild(sub);

        const actions = document.createElement("div");
        actions.className = "row-meta";

        if (!s.is_enabled) {
          const badge = document.createElement("span");
          badge.className = "tag tag-muted";
          badge.textContent = "Nonaktif";
          actions.appendChild(badge);
        }

        const playBtn = document.createElement("button");
        playBtn.type = "button";
        playBtn.className = "btn btn-accent btn-xs";
        playBtn.textContent = "Bunyikan";
        playBtn.addEventListener("click", async () => {
          try {
            await invoke("play_manual_bell", { filename: s.audio_filename });
            toast(`Memutar ${s.audio_filename}`);
          } catch (e) {
            toast(String(e), "err");
          }
        });
        actions.appendChild(playBtn);

        row.appendChild(main);
        row.appendChild(actions);
        box.appendChild(row);
      }
    } catch {
      meta.textContent = "Gagal memuat";
    }
  }

  async function loadRecentLogs() {
    try {
      const logs = await invoke("list_recent_logs");
      const box = $("desktop-logs-list");
      box.innerHTML = "";
      if (logs.length === 0) {
        box.innerHTML = '<div class="row-sub">Belum ada riwayat pengumuman</div>';
        return;
      }
      for (const l of logs) {
        const row = document.createElement("div");
        row.className = "row-item";
        row.innerHTML = `
          <div class="row-main">
            <div class="row-title">${esc(l.owner_name_snapshot)}</div>
            <div class="row-sub">${esc(l.started_at)}</div>
          </div>
          <span class="tag">${l.duration_seconds} dtk</span>
        `;
        box.appendChild(row);
      }
    } catch {}
  }

  async function loadAutostart() {
    try {
      isAutostartEnabled = Boolean(await invoke("is_autostart_enabled"));
      $("chk-autostart").checked = isAutostartEnabled;
      syncStartMinimizedUi();
    } catch {}
  }

  function esc(str) {
    return String(str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  $("btn-test-audio").onclick = async () => {
    try {
      await invoke("test_audio");
      toast("Uji audio diputar");
    } catch (e) {
      toast(String(e), "err");
    }
  };

  $("btn-stop-bell").onclick = async () => {
    try {
      await invoke("stop_bell");
      toast("Bel dihentikan");
    } catch (e) {
      toast(String(e), "err");
    }
  };

  $("btn-manual-bell").onclick = async () => {
    try {
      const filename = $("select-manual-file").value || "bell_default.wav";
      await invoke("play_manual_bell", { filename });
      toast(`Memutar ${filename}`);
    } catch (e) {
      toast(String(e), "err");
    }
  };

  $("select-manual-file").onchange = async (e) => {
    try {
      await invoke("update_settings", { req: { manual_bell_file: e.target.value } });
      toast(`Audio bel manual: ${e.target.value}`);
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("btn-mute").onclick = async () => {
    try {
      await invoke("update_settings", { req: { master_muted: !isMuted } });
      await refreshStatus();
    } catch (e) {
      toast(String(e), "err");
    }
  };

  $("slider-volume").onchange = async (e) => {
    const val = Number(e.target.value) / 100;
    $("volume-pct").textContent = `${e.target.value}%`;
    try {
      await invoke("update_settings", { req: { master_volume: val } });
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("select-device").onchange = async (e) => {
    try {
      const resolved = await invoke("select_audio_device", { deviceName: e.target.value });
      toast(`Output audio: ${resolved}`);
      await refreshStatus();
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("btn-refresh-devices").onclick = loadDevicesAndPorts;

  $("select-relay").onchange = async (e) => {
    try {
      await invoke("update_settings", { req: { relay_port: e.target.value } });
      toast("Port relay diperbarui");
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("btn-test-relay").onclick = async () => {
    try {
      await invoke("test_relay");
      toast("Sinyal uji relay terkirim");
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("select-profile").onchange = async (e) => {
    try {
      await invoke("activate_profile", { id: Number(e.target.value) });
      toast("Profil jadwal aktif diperbarui");
      await Promise.all([refreshStatus(), loadTodaySchedules()]);
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("chk-chime").onchange = async (e) => {
    try {
      await invoke("update_settings", { req: { chime_enabled: e.target.checked } });
      toast("Pengaturan nada pengumuman diperbarui");
    } catch (err) {
      toast(String(err), "err");
    }
  };

  $("chk-autostart").onchange = async (e) => {
    try {
      const enabled = Boolean(await invoke("set_autostart_enabled", { enabled: e.target.checked }));
      isAutostartEnabled = enabled;
      $("chk-autostart").checked = enabled;
      if (!enabled) {
        const updated = await invoke("update_settings", { req: { start_minimized: false } });
        startMinimizedSetting = Boolean(updated.start_minimized);
      }
      syncStartMinimizedUi();
      toast(enabled ? "Autostart aktif" : "Autostart nonaktif");
    } catch (err) {
      await loadAutostart();
      toast(String(err), "err");
    }
  };

  $("chk-start-minimized").onchange = async (e) => {
    if (!isAutostartEnabled) {
      e.target.checked = false;
      return;
    }
    const desired = e.target.checked;
    const prev = startMinimizedSetting;
    startMinimizedSetting = desired;
    try {
      const updated = await invoke("update_settings", { req: { start_minimized: desired } });
      startMinimizedSetting = Boolean(updated.start_minimized);
      syncStartMinimizedUi();
      toast(startMinimizedSetting ? "Mulai di latar belakang aktif" : "Mulai di latar belakang nonaktif");
    } catch (err) {
      startMinimizedSetting = prev;
      syncStartMinimizedUi();
      toast(String(err), "err");
    }
  };

  applyTheme(localStorage.getItem(THEME_KEY) || "dark");
  updateClock();
  setInterval(updateClock, 1000);
  refreshBranding();
  setInterval(refreshBranding, 3000);
  refreshStatus();
  setInterval(refreshStatus, 1000);
  loadDevicesAndPorts();
  loadProfilesAndAudio();
  loadTodaySchedules();
  setInterval(loadTodaySchedules, 5000);
  loadRecentLogs();
  setInterval(loadRecentLogs, 5000);
  loadAutostart();
})();
