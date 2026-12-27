(() => {
  const DAYS = ["Minggu", "Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu"];
  const DAY_ORDER = [1, 2, 3, 4, 5, 6, 0];
  const SESSION_KEY = "smartbell_session_token";
  const THEME_KEY = "smartbell_theme";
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

  let currentUser = null;
  let ws = null;
  let wsReconnectTimer = null;
  let isHoldingPtt = false;
  let isStoppingPtt = false;
  let pttTimerInterval = null;
  let pttStartTime = 0;
  let maxPagingSeconds = 120;
  let configuredDomainUrl = "";
  let channelLockedBy = null;

  // Audio capture state
  let audioCtx = null;
  let mediaStream = null;
  let sourceNode = null;
  let workletNode = null;
  let scriptNode = null;
  let zeroGain = null;

  // Admin state
  let profiles = [];
  let selectedProfileId = null;
  let selectedScheduleDay = new Date().getDay();
  let editingScheduleId = null;
  let copySourceDay = null;
  let audioFiles = [];

  const $ = (id) => document.getElementById(id);

  function applyTheme(theme) {
    const t = theme === "light" ? "light" : "dark";
    document.documentElement.setAttribute("data-theme", t);
    localStorage.setItem(THEME_KEY, t);
    document.querySelectorAll(".theme-toggle-btn").forEach((btn) => {
      const icon = btn.querySelector(".theme-icon");
      const text = btn.querySelector(".theme-text");
      if (icon) icon.innerHTML = t === "dark" ? SUN_ICON_SVG : MOON_ICON_SVG;
      if (text) text.textContent = t === "dark" ? "Terang" : "Gelap";
    });
  }

  function toggleTheme() {
    const cur = document.documentElement.getAttribute("data-theme") || "dark";
    applyTheme(cur === "dark" ? "light" : "dark");
  }

  function toast(msg, type = "info") {
    const el = document.createElement("div");
    el.className = `toast ${type}`;
    el.textContent = msg;
    $("toast-container").appendChild(el);
    setTimeout(() => el.remove(), 3500);
  }

  function getStoredSession() {
    return localStorage.getItem(SESSION_KEY) || "";
  }

  function setStoredSession(tok) {
    if (tok) localStorage.setItem(SESSION_KEY, tok);
    else localStorage.removeItem(SESSION_KEY);
  }

  async function apiFetch(url, options = {}) {
    const headers = new Headers(options.headers || {});
    const sess = getStoredSession();
    if (sess && !headers.has("Authorization")) {
      headers.set("Authorization", `Bearer ${sess}`);
    }
    const res = await fetch(url, {
      ...options,
      headers,
      credentials: "same-origin",
    });
    if (res.status === 401) {
      handleUnauthorized();
      throw new Error("Sesi berakhir, silakan masuk kembali");
    }
    if (!res.ok) {
      let errMsg = `HTTP ${res.status}`;
      let missingAudioFiles = null;
      try {
        const body = await res.json();
        if (body.error) errMsg = body.error;
        if (body.missing_audio_files) missingAudioFiles = body.missing_audio_files;
      } catch {}
      const err = new Error(errMsg);
      if (missingAudioFiles) err.missingAudioFiles = missingAudioFiles;
      throw err;
    }
    if (res.status === 204) return null;
    const ct = res.headers.get("content-type") || "";
    return ct.includes("application/json") ? res.json() : res.text();
  }

  function applyBrandingUi(branding) {
    const name = branding.school_name || "SmartBell Sekolah";
    document.title = name;
    $("login-school-name").textContent = name;
    $("topbar-school-name").textContent = name;
    if ($("set-school-name")) $("set-school-name").value = name;

    const logoHtml = branding.has_logo && branding.logo_url
      ? `<img src="${escapeHtml(branding.logo_url)}" alt="Logo Sekolah" />`
      : DEFAULT_BELL_SVG;

    $("login-brand-logo").innerHTML = logoHtml;
    $("topbar-logo").innerHTML = logoHtml;
    if ($("settings-logo-preview")) $("settings-logo-preview").innerHTML = logoHtml;
    if ($("delete-logo-btn")) {
      $("delete-logo-btn").classList.toggle("hidden", !branding.has_logo);
    }
  }

  async function loadBranding() {
    try {
      const res = await fetch("/api/branding", { cache: "no-store" });
      if (res.ok) {
        const data = await res.json();
        applyBrandingUi(data);
      }
    } catch {}
  }

  function handleUnauthorized() {
    setStoredSession("");
    currentUser = null;
    if (ws) {
      ws.close();
      ws = null;
    }
    $("app-view").classList.add("hidden");
    $("login-view").classList.remove("hidden");
  }

  async function doLogin(tokenCode) {
    $("login-error").classList.add("hidden");
    $("login-btn").disabled = true;
    try {
      const res = await fetch("/api/auth/login", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        credentials: "same-origin",
        body: JSON.stringify({ token: tokenCode.trim() }),
      });
      const data = await res.json();
      if (!res.ok) {
        throw new Error(data.error || "Gagal masuk");
      }
      setStoredSession(data.session_token);
      currentUser = data.user;
      enterApp();
    } catch (e) {
      $("login-error").textContent = e.message;
      $("login-error").classList.remove("hidden");
    } finally {
      $("login-btn").disabled = false;
    }
  }

  async function init() {
    applyTheme(localStorage.getItem(THEME_KEY) || "dark");
    await loadBranding();

    const params = new URLSearchParams(window.location.search);
    const magicToken = params.get("token");
    if (magicToken) {
      window.history.replaceState({}, document.title, window.location.pathname);
      await doLogin(magicToken);
      return;
    }

    try {
      const me = await fetch("/api/auth/me", {
        headers: getStoredSession()
          ? { Authorization: `Bearer ${getStoredSession()}` }
          : {},
        credentials: "same-origin",
      });
      if (me.ok) {
        currentUser = await me.json();
        enterApp();
        return;
      }
    } catch {}
    $("login-view").classList.remove("hidden");
  }

  async function enterApp() {
    $("login-view").classList.add("hidden");
    $("app-view").classList.remove("hidden");

    $("user-greeting").textContent = currentUser.owner_name;
    const roleBadge = $("user-role-badge");
    roleBadge.textContent = currentUser.role === "admin" ? "Admin" : "Guru";
    roleBadge.className = `badge ${currentUser.role === "admin" ? "badge-admin" : ""}`;

    if (currentUser.role === "admin") {
      $("admin-section").classList.remove("hidden");
      await loadAdminData();
    } else {
      $("admin-section").classList.add("hidden");
    }

    connectWebSocket();
  }

  function connectWebSocket() {
    if (wsReconnectTimer) {
      clearTimeout(wsReconnectTimer);
      wsReconnectTimer = null;
    }
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const sess = getStoredSession();
    const qs = sess ? `?session=${encodeURIComponent(sess)}` : "";
    ws = new WebSocket(`${proto}//${window.location.host}/ws/paging${qs}`);
    ws.binaryType = "arraybuffer";

    ws.onopen = () => {
      $("ws-conn-badge").textContent = "Terhubung";
      $("ws-conn-badge").className = "badge badge-ok";
      updatePttUi();
    };

    ws.onclose = () => {
      $("ws-conn-badge").textContent = "Terputus";
      $("ws-conn-badge").className = "badge badge-danger";
      stopLocalAudioCapture();
      stopPttTimer();
      isHoldingPtt = false;
      isStoppingPtt = false;
      updatePttUi();
      if (currentUser) {
        wsReconnectTimer = setTimeout(connectWebSocket, 2500);
      }
    };

    ws.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        handleWsMessage(msg);
      } catch {}
    };
  }

  function handleWsMessage(msg) {
    if (msg.type === "channel_status") {
      channelLockedBy = msg.locked && msg.speaker ? msg.speaker : null;
      updatePttUi();
    } else if (msg.type === "paging_ready") {
      if (msg.max_seconds) maxPagingSeconds = msg.max_seconds;
      if (isHoldingPtt) {
        startLocalAudioCapture().then((ok) => {
          if (ok) {
            startPttTimer();
            $("ptt-btn").classList.remove("preparing");
            $("ptt-btn").classList.add("active");
            $("ptt-btn-label").textContent = "Tekan untuk mengakhiri";
            $("ptt-btn").setAttribute("aria-label", "Tekan untuk mengakhiri");
            $("status-dot").className = "status-indicator live";
            $("channel-status-title").textContent = "Sedang mengudara";
            $("channel-status-sub").textContent = "Suara Anda disalurkan ke amplifier";
          } else {
            releasePtt();
          }
        });
      }
    } else if (msg.type === "paging_stopped") {
      stopLocalAudioCapture();
      stopPttTimer();
      isHoldingPtt = false;
      isStoppingPtt = false;
      $("ptt-btn").classList.remove("active", "preparing");
      if (msg.message) toast(msg.message, "info");
      updatePttUi();
      if (currentUser && currentUser.role === "admin") loadAuditLogs();
    } else if (msg.type === "error") {
      toast(msg.message || "Gagal menggunakan saluran", "error");
      stopLocalAudioCapture();
      stopPttTimer();
      isHoldingPtt = false;
      isStoppingPtt = false;
      $("ptt-btn").classList.remove("active", "preparing");
      updatePttUi();
    }
  }

  function updatePttUi() {
    const btn = $("ptt-btn");
    const dot = $("status-dot");
    const title = $("channel-status-title");
    const sub = $("channel-status-sub");

    const lockedByOther =
      channelLockedBy &&
      currentUser &&
      channelLockedBy.token_id !== currentUser.token_id;

    if (lockedByOther) {
      btn.disabled = true;
      btn.classList.remove("active", "preparing");
      dot.className = "status-indicator busy";
      title.textContent = `Digunakan oleh ${channelLockedBy.owner_name}`;
      sub.textContent = "Tunggu hingga pengumuman selesai";
      $("ptt-btn-label").textContent = "Saluran terkunci";
      return;
    }

    if (!ws || ws.readyState !== WebSocket.OPEN) {
      btn.disabled = true;
      dot.className = "status-indicator busy";
      title.textContent = "Koneksi terputus";
      sub.textContent = "Menghubungkan ulang ke server";
      $("ptt-btn-label").textContent = "Menghubungkan";
      return;
    }

    if (isStoppingPtt) {
      btn.disabled = true;
      btn.classList.remove("active", "preparing");
      dot.className = "status-indicator live";
      title.textContent = "Menutup saluran";
      sub.textContent = "Nada penutup sedang diputar";
      $("ptt-btn-label").textContent = "Menutup saluran";
      return;
    }

    btn.disabled = false;
    if (!isHoldingPtt) {
      dot.className = "status-indicator";
      title.textContent = "Saluran siap";
      sub.textContent = "Tekan tombol untuk mulai menyampaikan pengumuman";
      $("ptt-btn-label").textContent = "Tekan untuk mulai bicara";
      btn.setAttribute("aria-label", "Tekan untuk mulai bicara");
    }
  }

  function pressPtt() {
    if (isHoldingPtt || isStoppingPtt || $("ptt-btn").disabled) return;
    if (!ws || ws.readyState !== WebSocket.OPEN) return;

    if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
      toast("Akses mikrofon memerlukan koneksi HTTPS", "error");
      return;
    }

    isHoldingPtt = true;
    $("ptt-btn").classList.add("preparing");
    $("ptt-btn-label").textContent = "Menyiapkan Saluran";
    $("ptt-btn").setAttribute("aria-label", "Tekan untuk Membatalkan");
    $("status-dot").className = "status-indicator live";
    $("channel-status-title").textContent = "Menyiapkan Saluran";
    $("channel-status-sub").textContent = "Nada pembuka sedang diputar";

    ws.send(JSON.stringify({ action: "start" }));
  }

  function releasePtt() {
    if (!isHoldingPtt) return;
    isHoldingPtt = false;
    isStoppingPtt = true;
    stopLocalAudioCapture();
    stopPttTimer();
    $("ptt-btn").classList.remove("active", "preparing");
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ action: "stop" }));
    } else {
      isStoppingPtt = false;
    }
    updatePttUi();
  }

  async function startLocalAudioCapture() {
    try {
      mediaStream = await navigator.mediaDevices.getUserMedia({
        audio: {
          channelCount: 1,
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
        },
        video: false,
      });

      const AudioContextClass = window.AudioContext || window.webkitAudioContext;
      audioCtx = new AudioContextClass();
      if (audioCtx.state === "suspended") await audioCtx.resume();

      sourceNode = audioCtx.createMediaStreamSource(mediaStream);
      zeroGain = audioCtx.createGain();
      zeroGain.gain.value = 0;

      if (audioCtx.audioWorklet) {
        await audioCtx.audioWorklet.addModule("/pcm-worklet.js?v=20261215");
        workletNode = new AudioWorkletNode(audioCtx, "pcm-24k-processor");
        workletNode.port.onmessage = (e) => {
          sendPcmBuffer(e.data);
        };
        sourceNode.connect(workletNode);
        workletNode.connect(zeroGain);
        zeroGain.connect(audioCtx.destination);
      } else {
        const bufferSize = 2048;
        scriptNode = audioCtx.createScriptProcessor(bufferSize, 1, 1);
        let resamplePos = 0;
        const targetRate = 24000;
        scriptNode.onaudioprocess = (ev) => {
          const input = ev.inputBuffer.getChannelData(0);
          const ratio = audioCtx.sampleRate / targetRate;
          const outSamples = [];
          while (resamplePos < input.length) {
            const idx = Math.floor(resamplePos);
            const frac = resamplePos - idx;
            const s0 = input[idx];
            const s1 = idx + 1 < input.length ? input[idx + 1] : s0;
            const val = Math.max(-1, Math.min(1, s0 + (s1 - s0) * frac));
            outSamples.push(val < 0 ? val * 0x8000 : val * 0x7fff);
            resamplePos += ratio;
          }
          resamplePos -= input.length;
          if (outSamples.length > 0) {
            const arr = new Int16Array(outSamples);
            sendPcmBuffer(arr.buffer);
          }
        };
        sourceNode.connect(scriptNode);
        scriptNode.connect(zeroGain);
        zeroGain.connect(audioCtx.destination);
      }
      return true;
    } catch (e) {
      toast(`Gagal mengakses mikrofon: ${e.message}`, "error");
      stopLocalAudioCapture();
      return false;
    }
  }

  function sendPcmBuffer(arrayBuffer) {
    if (!isHoldingPtt || !ws || ws.readyState !== WebSocket.OPEN) return;
    ws.send(arrayBuffer);

    const view = new Int16Array(arrayBuffer);
    let peak = 0;
    for (let i = 0; i < view.length; i += 8) {
      const v = Math.abs(view[i]) / 32768;
      if (v > peak) peak = v;
    }
    $("mic-meter-bar").style.width = `${Math.min(100, Math.round(peak * 180))}%`;
  }

  function stopLocalAudioCapture() {
    $("mic-meter-bar").style.width = "0%";
    if (workletNode) { workletNode.disconnect(); workletNode = null; }
    if (scriptNode) { scriptNode.disconnect(); scriptNode = null; }
    if (sourceNode) { sourceNode.disconnect(); sourceNode = null; }
    if (zeroGain) { zeroGain.disconnect(); zeroGain = null; }
    if (mediaStream) {
      mediaStream.getTracks().forEach((t) => t.stop());
      mediaStream = null;
    }
    if (audioCtx) {
      audioCtx.close().catch(() => {});
      audioCtx = null;
    }
  }

  function startPttTimer() {
    stopPttTimer();
    pttStartTime = Date.now();
    $("ptt-timer").classList.remove("hidden");
    const update = () => {
      const sec = Math.floor((Date.now() - pttStartTime) / 1000);
      const m = String(Math.floor(sec / 60)).padStart(2, "0");
      const s = String(sec % 60).padStart(2, "0");
      $("ptt-timer").textContent = `${m}:${s}`;
    };
    update();
    pttTimerInterval = setInterval(update, 500);
  }

  function stopPttTimer() {
    if (pttTimerInterval) {
      clearInterval(pttTimerInterval);
      pttTimerInterval = null;
    }
    $("ptt-timer").classList.add("hidden");
  }

  async function loadAuditLogs() {
    try {
      const logs = await apiFetch("/api/logs");
      renderLogs($("audit-logs-list"), logs);
    } catch {}
  }

  function renderLogs(container, logs) {
    container.innerHTML = "";
    if (!logs || logs.length === 0) {
      container.innerHTML = '<div class="empty-state">Belum ada riwayat pengumuman</div>';
      return;
    }
    for (const log of logs) {
      const div = document.createElement("div");
      div.className = "list-item";
      div.innerHTML = `
        <div class="item-main">
          <div class="item-title">${escapeHtml(log.owner_name_snapshot)}</div>
          <div class="item-sub">${escapeHtml(log.started_at)}</div>
        </div>
        <span class="badge">${log.duration_seconds} dtk</span>
      `;
      container.appendChild(div);
    }
  }

  async function loadAdminData() {
    await Promise.all([
      loadProfilesAndSchedules(),
      loadAudioFiles(),
      loadTokens(),
      loadAuditLogs(),
      loadWebSettings(),
      loadBranding(),
    ]);
  }

  async function loadProfilesAndSchedules() {
    profiles = await apiFetch("/api/profiles");
    const active = profiles.find((p) => p.is_active) || profiles[0];
    if (!selectedProfileId && active) selectedProfileId = active.id;

    const listEl = $("profiles-list");
    const selectEl = $("sched-profile-id");
    listEl.innerHTML = "";
    selectEl.innerHTML = "";

    for (const p of profiles) {
      const opt = document.createElement("option");
      opt.value = p.id;
      opt.textContent = p.is_active ? `${p.name} — Aktif` : p.name;
      if (p.id === selectedProfileId) opt.selected = true;
      selectEl.appendChild(opt);

      const chip = document.createElement("div");
      chip.className = `profile-chip ${p.is_active ? "active" : ""} ${p.id === selectedProfileId ? "viewing" : ""}`;
      chip.innerHTML = `
        <span><strong>${escapeHtml(p.name)}</strong></span>
        ${
          p.is_active
            ? '<span class="badge badge-ok">Aktif</span>'
            : `<button class="btn btn-ghost btn-xs" data-act="activate" data-id="${p.id}">Aktifkan</button>
               <button class="btn btn-danger btn-xs" data-act="del" data-id="${p.id}">Hapus</button>`
        }
        <button class="btn btn-ghost btn-xs" data-act="view" data-id="${p.id}">Lihat</button>
      `;
      chip.addEventListener("click", async (e) => {
        const btn = e.target.closest("button");
        if (!btn) return;
        const id = Number(btn.dataset.id);
        if (btn.dataset.act === "activate") {
          await apiFetch(`/api/profiles/${id}/activate`, { method: "POST" });
          selectedProfileId = id;
          resetScheduleFormMode();
          toast("Profil jadwal diaktifkan", "success");
          await loadProfilesAndSchedules();
        } else if (btn.dataset.act === "del") {
          await apiFetch(`/api/profiles/${id}`, { method: "DELETE" });
          if (selectedProfileId === id) selectedProfileId = null;
          resetScheduleFormMode();
          toast("Profil dihapus", "success");
          await loadProfilesAndSchedules();
        } else if (btn.dataset.act === "view") {
          selectedProfileId = id;
          resetScheduleFormMode();
          await loadProfilesAndSchedules();
        }
      });
      listEl.appendChild(chip);
    }

    await loadSchedulesForSelected();
  }

  function resetScheduleFormMode() {
    editingScheduleId = null;
    $("schedule-form-title").textContent = "Tambah Jadwal";
    $("sched-submit-btn").textContent = "Simpan Jadwal";
    $("cancel-edit-schedule-btn").classList.add("hidden");
    $("sched-profile-id").disabled = false;
    $("sched-label").value = "";
    if (selectedProfileId) $("sched-profile-id").value = String(selectedProfileId);
  }

  function enterScheduleEditMode(s) {
    editingScheduleId = s.id;
    $("schedule-form-title").textContent = "Ubah Jadwal";
    $("sched-submit-btn").textContent = "Simpan Perubahan";
    $("cancel-edit-schedule-btn").classList.remove("hidden");
    $("sched-profile-id").value = String(s.profile_id);
    $("sched-profile-id").disabled = true;
    $("sched-day").value = String(s.day_of_week);
    $("sched-time").value = s.time_hhmmss;
    $("sched-label").value = s.label;
    $("sched-audio").value = s.audio_filename;
    $("schedule-form-card").scrollIntoView({ behavior: "smooth", block: "nearest" });
  }

  function openCopyModal(sourceDay) {
    copySourceDay = sourceDay;
    const prof = profiles.find((p) => p.id === selectedProfileId);
    $("copy-source-label").textContent = DAYS[sourceDay];
    $("copy-profile-label").textContent = prof ? prof.name : "-";
    $("copy-replace-existing").checked = false;

    const grid = $("copy-target-days");
    grid.innerHTML = "";
    for (const d of DAY_ORDER) {
      const isSource = d === sourceDay;
      const lbl = document.createElement("label");
      lbl.className = `day-check-item ${isSource ? "disabled" : ""}`;
      lbl.innerHTML = `
        <input type="checkbox" value="${d}" ${isSource ? "disabled" : ""} />
        <span>${DAYS[d]}</span>
      `;
      grid.appendChild(lbl);
    }
    $("copy-schedule-modal").classList.remove("hidden");
  }

  function closeCopyModal() {
    $("copy-schedule-modal").classList.add("hidden");
    copySourceDay = null;
  }

  async function loadSchedulesForSelected() {
    const prof = profiles.find((p) => p.id === selectedProfileId);
    $("sched-profile-title").textContent = prof ? prof.name : "-";
    if (!selectedProfileId) return;

    const schedules = await apiFetch(`/api/schedules?profile_id=${selectedProfileId}`);
    const tabsEl = $("schedule-day-tabs");
    const listEl = $("schedules-list");
    tabsEl.innerHTML = "";
    listEl.innerHTML = "";

    const byDay = new Map(DAY_ORDER.map((d) => [d, []]));
    for (const s of schedules) {
      if (byDay.has(s.day_of_week)) {
        byDay.get(s.day_of_week).push(s);
      }
    }

    if (!DAY_ORDER.includes(selectedScheduleDay)) {
      selectedScheduleDay = 1;
    }

    for (const day of DAY_ORDER) {
      const count = (byDay.get(day) || []).length;
      const tabBtn = document.createElement("button");
      tabBtn.type = "button";
      tabBtn.role = "tab";
      tabBtn.className = `day-tab-btn ${day === selectedScheduleDay ? "active" : ""}`;
      tabBtn.innerHTML = `
        <span>${DAYS[day]}</span>
        <span class="badge ${count > 0 ? "badge-ok" : "badge-muted"}">${count}</span>
      `;
      tabBtn.onclick = () => {
        selectedScheduleDay = day;
        renderDaySchedulePanel(byDay);
        tabsEl.querySelectorAll(".day-tab-btn").forEach((b, idx) => {
          b.classList.toggle("active", DAY_ORDER[idx] === day);
        });
      };
      tabsEl.appendChild(tabBtn);
    }

    renderDaySchedulePanel(byDay);
  }

  function renderDaySchedulePanel(byDay) {
    const listEl = $("schedules-list");
    listEl.innerHTML = "";
    const day = selectedScheduleDay;
    const daySchedules = byDay.get(day) || [];

    const header = document.createElement("div");
    header.className = "day-group-header";
    header.innerHTML = `
      <div class="day-group-title">
        <span>${DAYS[day]}</span>
        <span class="badge ${daySchedules.length > 0 ? "badge-ok" : "badge-muted"}">${daySchedules.length} jadwal</span>
      </div>
      <div class="day-group-actions">
        <button class="btn btn-primary btn-xs" data-day-act="add">+ Tambah</button>
        <button class="btn btn-ghost btn-xs" data-day-act="copy" ${daySchedules.length === 0 ? "disabled" : ""}>Salin ke Hari Lain</button>
      </div>
    `;

    header.querySelector('[data-day-act="add"]').onclick = () => {
      resetScheduleFormMode();
      $("sched-day").value = String(day);
      $("schedule-form-card").scrollIntoView({ behavior: "smooth", block: "nearest" });
      $("sched-label").focus();
    };
    header.querySelector('[data-day-act="copy"]').onclick = () => openCopyModal(day);
    listEl.appendChild(header);

    const itemsWrap = document.createElement("div");
    itemsWrap.className = "list-stack";

    if (daySchedules.length === 0) {
      itemsWrap.innerHTML = `<div class="empty-state">Belum ada jadwal untuk hari ${DAYS[day]}.</div>`;
    } else {
      for (const s of daySchedules) {
        const item = document.createElement("div");
        item.className = "list-item";
        item.innerHTML = `
          <div class="item-main">
            <div class="item-title">${escapeHtml(s.time_hhmmss)} &bull; ${escapeHtml(s.label)}</div>
            <div class="item-sub">${escapeHtml(s.audio_filename)}</div>
          </div>
          <div class="item-actions">
            <button class="btn btn-ghost btn-xs" data-act="edit">Ubah</button>
            <button class="btn btn-xs ${s.is_enabled ? "btn-success" : "btn-ghost"}" data-act="toggle">
              ${s.is_enabled ? "Aktif" : "Nonaktif"}
            </button>
            <button class="btn btn-danger btn-xs" data-act="del">Hapus</button>
          </div>
        `;
        item.querySelector('[data-act="edit"]').onclick = () => enterScheduleEditMode(s);
        item.querySelector('[data-act="toggle"]').onclick = async () => {
          await apiFetch(`/api/schedules/${s.id}`, {
            method: "PATCH",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ is_enabled: !s.is_enabled }),
          });
          await loadSchedulesForSelected();
        };
        item.querySelector('[data-act="del"]').onclick = async () => {
          if (!confirm(`Hapus jadwal "${s.label}" pada ${s.time_hhmmss}?`)) return;
          await apiFetch(`/api/schedules/${s.id}`, { method: "DELETE" });
          if (editingScheduleId === s.id) resetScheduleFormMode();
          toast("Jadwal dihapus", "success");
          await loadSchedulesForSelected();
        };
        itemsWrap.appendChild(item);
      }
    }

    listEl.appendChild(itemsWrap);
  }

  async function loadAudioFiles() {
    audioFiles = await apiFetch("/api/audio");
    const select = $("sched-audio");
    const list = $("audio-files-list");
    select.innerHTML = "";
    list.innerHTML = "";

    for (const f of audioFiles) {
      if (!f.is_system) {
        const opt = document.createElement("option");
        opt.value = f.filename;
        opt.textContent = f.filename;
        select.appendChild(opt);
      }
      const item = document.createElement("div");
      item.className = "list-item";
      item.innerHTML = `
        <div class="item-main">
          <div class="item-title">${escapeHtml(f.filename)} ${f.is_system ? '<span class="badge">Sistem</span>' : ""}</div>
          <div class="item-sub">${(f.size_bytes / 1024).toFixed(1)} KB</div>
        </div>
        <div class="item-actions">
          <button class="btn btn-accent btn-xs" data-act="play">Bunyikan</button>
          ${f.is_system || f.filename === "bell_default.wav" ? "" : '<button class="btn btn-danger btn-xs" data-act="del">Hapus</button>'}
        </div>
      `;
      item.querySelector('[data-act="play"]').onclick = async () => {
        await apiFetch("/api/audio/play", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ filename: f.filename }),
        });
        toast(`Memutar ${f.filename}`, "success");
      };
      const delBtn = item.querySelector('[data-act="del"]');
      if (delBtn) {
        delBtn.onclick = async () => {
          await apiFetch(`/api/audio/${encodeURIComponent(f.filename)}`, { method: "DELETE" });
          toast("File audio dihapus", "success");
          await loadAudioFiles();
        };
      }
      list.appendChild(item);
    }
  }

  async function loadTokens() {
    const tokens = await apiFetch("/api/tokens");
    const list = $("tokens-list");
    list.innerHTML = "";
    const baseOrigin = configuredDomainUrl
      ? (configuredDomainUrl.startsWith("http://") || configuredDomainUrl.startsWith("https://")
          ? configuredDomainUrl
          : `https://${configuredDomainUrl}`)
      : window.location.origin;
    for (const t of tokens) {
      const magicUrl = `${baseOrigin}/?token=${encodeURIComponent(t.token_code)}`;
      const item = document.createElement("div");
      item.className = "list-item";
      item.innerHTML = `
        <div class="item-main">
          <div class="item-title">
            ${escapeHtml(t.owner_name)}
            <span class="badge ${t.role === "admin" ? "badge-admin" : ""}">${t.role === "admin" ? "Admin" : "Guru"}</span>
            <span class="badge ${t.is_active ? "badge-ok" : "badge-danger"}">${t.is_active ? "Aktif" : "Nonaktif"}</span>
          </div>
          <div class="item-sub"><span class="code-pill">${escapeHtml(t.token_code)}</span> &middot; ${escapeHtml(t.created_at)}</div>
        </div>
        <div class="item-actions">
          <button class="btn btn-ghost btn-xs" data-act="copy">Salin Tautan</button>
          <button class="btn btn-ghost btn-xs" data-act="rename">Ubah Nama</button>
          <button class="btn btn-xs ${t.is_active ? "btn-danger" : "btn-success"}" data-act="toggle">
            ${t.is_active ? "Nonaktifkan" : "Aktifkan"}
          </button>
          <button class="btn btn-danger btn-xs" data-act="del">Hapus</button>
        </div>
      `;
      item.querySelector('[data-act="copy"]').onclick = async () => {
        try {
          await navigator.clipboard.writeText(magicUrl);
          toast("Tautan masuk disalin", "success");
        } catch {
          prompt("Salin tautan masuk:", magicUrl);
        }
      };
      item.querySelector('[data-act="rename"]').onclick = async () => {
        const nextName = prompt("Nama pemilik token:", t.owner_name);
        if (!nextName || !nextName.trim()) return;
        try {
          await apiFetch(`/api/tokens/${t.id}`, {
            method: "PATCH",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ owner_name: nextName.trim() }),
          });
          await loadTokens();
        } catch (e) {
          toast(e.message, "error");
        }
      };
      item.querySelector('[data-act="toggle"]').onclick = async () => {
        try {
          await apiFetch(`/api/tokens/${t.id}`, {
            method: "PATCH",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ is_active: !t.is_active }),
          });
          await loadTokens();
        } catch (e) {
          toast(e.message, "error");
        }
      };
      item.querySelector('[data-act="del"]').onclick = async () => {
        if (!confirm(`Hapus token ${t.token_code}?`)) return;
        try {
          await apiFetch(`/api/tokens/${t.id}`, { method: "DELETE" });
          toast("Token dihapus", "success");
          await loadTokens();
        } catch (e) {
          toast(e.message, "error");
        }
      };
      list.appendChild(item);
    }
  }

  async function loadWebSettings() {
    try {
      const s = await apiFetch("/api/settings");
      $("set-chime").value = s.chime_enabled ? "true" : "false";
      $("set-max-secs").value = s.max_paging_seconds;
      $("set-school-name").value = s.school_name || "SmartBell Sekolah";
      configuredDomainUrl = s.domain_url || "";
      $("set-domain-url").value = configuredDomainUrl;
      maxPagingSeconds = s.max_paging_seconds;
    } catch {}
  }

  function escapeHtml(str) {
    return String(str)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  // Event Listeners
  $("login-theme-btn").addEventListener("click", toggleTheme);
  $("app-theme-btn").addEventListener("click", toggleTheme);

  $("login-form").addEventListener("submit", (e) => {
    e.preventDefault();
    doLogin($("token-input").value);
  });

  $("logout-btn").addEventListener("click", async () => {
    await fetch("/api/auth/logout", { method: "POST", credentials: "same-origin" }).catch(() => {});
    handleUnauthorized();
  });

  const pttBtn = $("ptt-btn");
  pttBtn.addEventListener("click", () => {
    if (pttBtn.disabled) return;
    if (isHoldingPtt) {
      releasePtt();
    } else {
      pressPtt();
    }
  });
  pttBtn.addEventListener("contextmenu", (e) => e.preventDefault());

  $("refresh-audit-btn").addEventListener("click", loadAuditLogs);

  document.querySelectorAll(".tab-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll(".tab-btn").forEach((b) => b.classList.remove("active"));
      document.querySelectorAll(".tab-panel").forEach((p) => p.classList.add("hidden"));
      btn.classList.add("active");
      $(`tab-${btn.dataset.tab}`).classList.remove("hidden");
    });
  });

  $("create-profile-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      await apiFetch("/api/profiles", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ name: $("new-profile-name").value }),
      });
      $("new-profile-name").value = "";
      toast("Profil baru dibuat", "success");
      await loadProfilesAndSchedules();
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("sched-profile-id").addEventListener("change", async (e) => {
    if (editingScheduleId !== null) return;
    selectedProfileId = Number(e.target.value);
    await loadProfilesAndSchedules();
  });

  $("cancel-edit-schedule-btn").addEventListener("click", resetScheduleFormMode);

  $("create-schedule-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const pid = Number($("sched-profile-id").value);
      const payload = {
        day_of_week: Number($("sched-day").value),
        time_hhmmss: $("sched-time").value,
        label: $("sched-label").value,
        audio_filename: $("sched-audio").value,
      };
      if (editingScheduleId !== null) {
        await apiFetch(`/api/schedules/${editingScheduleId}`, {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        toast("Jadwal diperbarui", "success");
        resetScheduleFormMode();
      } else {
        await apiFetch("/api/schedules", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ profile_id: pid, ...payload }),
        });
        $("sched-label").value = "";
        selectedProfileId = pid;
        selectedScheduleDay = payload.day_of_week;
        toast("Jadwal ditambahkan", "success");
      }
      await loadSchedulesForSelected();
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("close-copy-modal-btn").addEventListener("click", closeCopyModal);
  $("cancel-copy-modal-btn").addEventListener("click", closeCopyModal);
  $("copy-schedule-modal").addEventListener("click", (e) => {
    if (e.target === $("copy-schedule-modal")) closeCopyModal();
  });

  $("copy-pick-weekdays").addEventListener("click", () => {
    $("copy-target-days")
      .querySelectorAll('input[type="checkbox"]:not(:disabled)')
      .forEach((cb) => {
        const val = Number(cb.value);
        cb.checked = val >= 1 && val <= 5;
      });
  });

  $("copy-pick-all").addEventListener("click", () => {
    $("copy-target-days")
      .querySelectorAll('input[type="checkbox"]:not(:disabled)')
      .forEach((cb) => {
        cb.checked = true;
      });
  });

  $("copy-schedule-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    if (copySourceDay === null || !selectedProfileId) return;
    const targetDays = Array.from(
      $("copy-target-days").querySelectorAll('input[type="checkbox"]:checked')
    ).map((cb) => Number(cb.value));

    if (targetDays.length === 0) {
      toast("Pilih minimal 1 hari tujuan", "error");
      return;
    }

    try {
      const res = await apiFetch("/api/schedules/copy", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          profile_id: selectedProfileId,
          source_day: copySourceDay,
          target_days: targetDays,
          replace_existing: $("copy-replace-existing").checked,
        }),
      });
      closeCopyModal();
      toast(`${res.copied_count} jadwal disalin`, "success");
      await loadSchedulesForSelected();
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("backup-schedules-btn").addEventListener("click", async () => {
    try {
      const headers = new Headers();
      const sess = getStoredSession();
      if (sess) headers.set("Authorization", `Bearer ${sess}`);
      const res = await fetch("/api/schedules/backup", {
        headers,
        credentials: "same-origin",
      });
      if (!res.ok) {
        let msg = `HTTP ${res.status}`;
        try {
          const j = await res.json();
          if (j.error) msg = j.error;
        } catch {}
        throw new Error(msg);
      }
      const blob = await res.blob();
      const cd = res.headers.get("content-disposition") || "";
      const match = cd.match(/filename="?([^"]+)"?/);
      const filename = match ? match[1] : "smartbell-jadwal-backup.json";
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      a.remove();
      URL.revokeObjectURL(url);
      toast("File cadangan diunduh", "success");
    } catch (err) {
      toast(`Gagal mengunduh cadangan: ${err.message}`, "error");
    }
  });

  $("restore-schedules-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const fb = $("restore-feedback");
    fb.className = "restore-feedback hidden";
    fb.innerHTML = "";

    const file = $("restore-file-input").files[0];
    if (!file) return;

    let backupObj;
    try {
      const text = await file.text();
      backupObj = JSON.parse(text);
    } catch {
      fb.className = "restore-feedback err";
      fb.textContent = "Format file JSON cadangan tidak valid.";
      return;
    }

    $("restore-submit-btn").disabled = true;
    try {
      const res = await apiFetch("/api/schedules/restore", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          backup: backupObj,
          mode: $("restore-mode").value,
          fallback_missing_audio: $("restore-fallback-audio").checked,
        }),
      });
      $("restore-file-input").value = "";
      selectedProfileId = null;
      await loadProfilesAndSchedules();

      let html = `<strong>Pemulihan berhasil:</strong> ${res.restored_profiles} profil dan ${res.restored_schedules} jadwal dipulihkan.`;
      if (res.warnings && res.warnings.length > 0) {
        html += `<ul>${res.warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join("")}</ul>`;
      }
      fb.className = "restore-feedback ok";
      fb.innerHTML = html;
      toast("Jadwal berhasil dipulihkan", "success");
    } catch (err) {
      let html = `<strong>Pemulihan dibatalkan:</strong> ${escapeHtml(err.message)}`;
      if (err.missingAudioFiles && err.missingAudioFiles.length > 0) {
        html += `<div class="restore-feedback-note">Unggah file audio berikut pada menu <strong>Audio dan bel</strong> atau aktifkan penggantian ke <code>bell_default.wav</code>:</div><ul>`;
        for (const m of err.missingAudioFiles) {
          html += `<li><code>${escapeHtml(m.audio_filename)}</code> &mdash; profil <strong>${escapeHtml(m.profile_name)}</strong>, ${DAYS[m.day_of_week]} ${escapeHtml(m.time_hhmmss)} &bull; ${escapeHtml(m.label)}</li>`;
        }
        html += "</ul>";
      }
      fb.className = "restore-feedback err";
      fb.innerHTML = html;
      toast("Pemulihan dibatalkan", "error");
    } finally {
      $("restore-submit-btn").disabled = false;
    }
  });

  $("upload-audio-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const file = $("audio-file-input").files[0];
    if (!file) return;
    const fd = new FormData();
    fd.append("file", file);
    try {
      await apiFetch("/api/audio/upload", { method: "POST", body: fd });
      $("audio-file-input").value = "";
      toast("File audio berhasil diunggah", "success");
      await loadAudioFiles();
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("create-token-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const customCode = $("tok-code").value.trim();
      await apiFetch("/api/tokens", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          owner_name: $("tok-owner").value,
          role: $("tok-role").value,
          token_code: customCode ? customCode : null,
        }),
      });
      $("tok-owner").value = "";
      $("tok-code").value = "";
      toast("Token akses dibuat", "success");
      await loadTokens();
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("school-name-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      await apiFetch("/api/settings", {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          school_name: $("set-school-name").value.trim(),
        }),
      });
      await loadBranding();
      toast("Nama sekolah diperbarui", "success");
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("upload-logo-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const file = $("logo-file-input").files[0];
    if (!file) return;
    const fd = new FormData();
    fd.append("file", file);
    try {
      const branding = await apiFetch("/api/branding/logo", { method: "POST", body: fd });
      $("logo-file-input").value = "";
      applyBrandingUi(branding);
      toast("Logo sekolah diunggah", "success");
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("delete-logo-btn").addEventListener("click", async () => {
    if (!confirm("Hapus logo sekolah saat ini?")) return;
    try {
      const branding = await apiFetch("/api/branding/logo", { method: "DELETE" });
      applyBrandingUi(branding);
      toast("Logo sekolah dihapus", "success");
    } catch (err) {
      toast(err.message, "error");
    }
  });

  $("web-settings-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      const updated = await apiFetch("/api/settings", {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          domain_url: $("set-domain-url").value.trim(),
          chime_enabled: $("set-chime").value === "true",
          max_paging_seconds: Number($("set-max-secs").value),
        }),
      });
      configuredDomainUrl = updated.domain_url || "";
      await loadTokens();
      toast("Pengaturan disimpan", "success");
    } catch (err) {
      toast(err.message, "error");
    }
  });

  init();
})();
