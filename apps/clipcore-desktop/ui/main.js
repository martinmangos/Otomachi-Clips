const invoke = window.__TAURI__?.core?.invoke;

const $ = (id) => document.getElementById(id);

const state = {
  status: null,
  config: null,
  sources: [],
  activeSource: null,
  switchingSource: false,
  clips: [],
  view: "dashboard",
  online: false,
  polling: false,
  loadedOnce: false,
};

const viewCopy = {
  dashboard: ["Dashboard", "Retroactive capture — save the last minute of gameplay."],
  library: ["Library", "Every clip saved by the engine, newest first."],
  settings: ["Settings", "Live capture parameters and source information."],
};

function esc(value) {
  return String(value).replace(/[&<>"']/g, (char) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  })[char]);
}

function fmtDuration(seconds) {
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return rest ? `${minutes}m ${rest}s` : `${minutes}m`;
}

function fmtDate(nanos) {
  if (!nanos) return "unknown date";
  const date = new Date(Number(nanos) / 1e6);
  if (Number.isNaN(date.getTime())) return "unknown date";
  return date.toLocaleString(undefined, {
    year: "numeric",
    month: "short",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function basename(path) {
  const parts = String(path).split(/[\\/]/);
  return parts[parts.length - 1] || "clip";
}

function toast(message, kind = "ok") {
  const node = $("toast");
  node.textContent = message;
  node.className = `toast show ${kind}`;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => {
    node.className = "toast";
  }, 4200);
}

async function api(command, args) {
  if (!invoke) {
    throw new Error("Tauri API unavailable. Launch the desktop app, not the HTML file.");
  }
  return invoke(command, args);
}

/* ── Connection & status ─────────────────────────────────── */

function setOnline(online, error) {
  const wasOnline = state.online;
  state.online = online;

  $("engine-dot").className = `dot ${online ? "online" : "offline"}`;
  $("conn-dot").className = `dot ${online ? "online" : "offline"}`;
  $("engine-label").textContent = online ? "Engine connected" : "Engine offline";
  $("conn-text").textContent = online ? "Connected" : "Offline";
  $("engine-hint").innerHTML = online
    ? "Named Pipe session active. Replay capture is running."
    : "Run <code>clipcore-engine</code> to connect over the Named Pipe.";

  if (!online) {
    state.loadedOnce = false;
    $("stat-state").textContent = "Offline";
    $("stat-recording").textContent = error ? "Connection failed" : "Not connected";
    $("stat-fps").textContent = "—";
    $("stat-bitrate").textContent = "—";
    $("stat-duration").textContent = "—";
    $("buffer-pct").textContent = "0%";
    $("buffer-bar").style.width = "0%";
    $("buffer-bar").classList.remove("hot");
    $("buffer-caption").textContent = "Waiting for the engine…";
    state.activeSource = null;
    renderActiveSource();
  }

  if (online && !wasOnline && !state.loadedOnce) {
    state.loadedOnce = true;
    refreshConfig();
    refreshSources();
    refreshClips();
    refreshConnectionInfo();
  }

  updateActionButtons();
}

function updateActionButtons() {
  const status = state.status;
  const online = state.online && status;
  const recording = Boolean(status?.is_recording);
  const hasBuffer = Number(status?.buffer_usage_percent || 0) > 0;

  $("btn-start").disabled = !online || recording;
  $("btn-stop").disabled = !online || !recording;
  $("btn-save").disabled = !online || !hasBuffer;
  $("btn-quick-save").disabled = !online || !hasBuffer;
  $("btn-apply").disabled = !online;
}

function renderStatus(status) {
  state.status = status;

  $("stat-state").textContent = status.state;
  $("stat-recording").textContent = status.is_recording ? "Recording into buffer" : "Capture idle";
  $("stat-fps").textContent = `${status.fps} FPS`;
  $("stat-bitrate").textContent = `${(status.bitrate_kbps / 1000).toFixed(1)} Mbps`;
  $("stat-duration").textContent = fmtDuration(status.replay_duration_seconds);

  const usage = Math.max(0, Math.min(100, Number(status.buffer_usage_percent) || 0));
  $("buffer-pct").textContent = `${usage.toFixed(1)}%`;
  $("buffer-bar").style.width = `${usage}%`;
  $("buffer-bar").classList.toggle("hot", usage >= 85);
  $("buffer-caption").textContent = status.is_recording
    ? `${fmtDuration(status.replay_duration_seconds)} buffer · ${usage.toFixed(1)}% filled`
    : "Capture is stopped. Start it to fill the replay buffer.";

  updateActionButtons();
}

async function refreshStatus() {
  try {
    const status = await api("engine_status");
    renderStatus(status);
    setOnline(true);
  } catch (error) {
    setOnline(false, error);
    return;
  }
  await refreshActiveSource();
}

async function poll() {
  if (state.polling) return;
  state.polling = true;
  try {
    await refreshStatus();
  } finally {
    state.polling = false;
  }
}

/* ── Config, sources, clips ──────────────────────────────── */

async function refreshConfig() {
  try {
    const config = await api("get_config");
    state.config = config;
    $("set-fps").value = config.target_fps;
    $("set-bitrate").value = config.target_bitrate_kbps;
    $("set-duration").textContent = fmtDuration(config.replay_duration_seconds);
    $("set-output").textContent = config.output_path;
  } catch {
    // The engine may be offline; settings stay at their last values.
  }
}

async function refreshSources() {
  try {
    state.sources = await api("get_sources");
    renderSources();
    renderActiveSource();
  } catch {
    // ignore while offline
  }
}

async function refreshConnectionInfo() {
  try {
    const info = await api("connection_info");
    $("pipe-label").textContent = info.pipe_name;
    $("info-pipe").textContent = info.pipe_name;
    $("info-db").textContent = info.database;
    $("info-config").textContent = info.config_path;
  } catch {
    // ignore
  }
}

async function refreshClips() {
  try {
    state.clips = await api("list_clips");
  } catch {
    state.clips = state.clips || [];
  }
  $("library-count").textContent = String(state.clips.length);
  $("stat-clips").textContent = String(state.clips.length);
  renderClips();
}

function renderClips() {
  renderClipContainer($("recent-clips"), state.clips.slice(0, 3), "No clips yet. Save one from the dashboard.");
  renderClipContainer($("library-list"), state.clips, "No clips yet. Save one from the dashboard.");
}

function renderClipContainer(container, clips, emptyMessage) {
  container.innerHTML = "";
  container.classList.toggle("empty", clips.length === 0);

  if (clips.length === 0) {
    container.textContent = emptyMessage;
    return;
  }

  for (const clip of clips) {
    const row = document.createElement("div");
    row.className = "clip-row";
    row.innerHTML = `
      <div class="clip-thumb">▶</div>
      <div class="clip-main">
        <div class="clip-name">${esc(basename(clip.file_path))}</div>
        <div class="clip-meta">${esc(clip.resolution)} · ${esc(clip.fps)} fps · ${esc(fmtDate(clip.created_at))}</div>
      </div>
      <div class="clip-actions">
        <button class="btn ghost small" data-reveal="${esc(clip.file_path)}">Show</button>
      </div>
    `;
    container.appendChild(row);
  }
}

function renderSources() {
  const container = $("sources-list");
  container.innerHTML = "";

  if (state.sources.length === 0) {
    container.classList.add("empty");
    container.textContent = "Connect the engine to list sources.";
    return;
  }

  container.classList.remove("empty");
  const activeId = state.activeSource?.source_id;
  for (const source of state.sources) {
    const row = document.createElement("div");
    const isActive = source.id === activeId;
    row.className = isActive ? "source-row active" : "source-row";
    const resolution = source.resolution
      ? `${source.resolution[0]}×${source.resolution[1]}`
      : "auto";
    const action = isActive
      ? `<span class="badge live">Activa</span>`
      : `<button class="btn ghost small" data-use-source="${esc(source.id)}" ${state.switchingSource ? "disabled" : ""}>Usar esta fuente</button>`;
    row.innerHTML = `
      <div>
        <div class="source-name">${esc(source.name)}</div>
        <div class="source-kind">${esc(source.kind)} · ${esc(resolution)}</div>
      </div>
      <div class="source-actions">
        <span class="badge">${esc(source.id)}</span>
        ${action}
      </div>
    `;
    container.appendChild(row);
  }
}

/* Dashboard line and settings field for the active source. */
function renderActiveSource() {
  const active = state.activeSource;
  const source = state.sources.find((item) => item.id === active?.source_id);
  const name = source ? source.name : active?.source_id || "—";
  const hasFrames = Boolean(active && active.width > 0 && active.height > 0);
  const resolution = hasFrames ? `${active.width}×${active.height}` : "sin señal";

  $("active-source").textContent = active
    ? `Fuente: ${name} · ${resolution}`
    : "Fuente: —";
  $("set-resolution").textContent = active ? `${name} (${active.source_id})` : "—";
}

async function refreshActiveSource() {
  try {
    const next = await api("get_active_source");
    const changed = next.source_id !== state.activeSource?.source_id;
    state.activeSource = next;
    renderActiveSource();
    if (changed) renderSources();
  } catch {
    // ignore while offline
  }
}

/* ── Actions ─────────────────────────────────────────────── */

function defaultClipName() {
  const now = new Date();
  const pad = (value) => String(value).padStart(2, "0");
  return `clip-${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
}

async function saveReplay() {
  if (!state.online) {
    toast("Engine offline. Start clipcore-engine first.", "err");
    return;
  }

  const name = $("clip-name").value.trim() || defaultClipName();
  const duration = Number($("clip-duration").value) || 60;

  $("btn-save").disabled = true;
  $("btn-quick-save").disabled = true;

  try {
    const saved = await api("save_replay", { name, durationSeconds: duration });
    toast(`Saved ${basename(saved.path)}`, "ok");
    $("clip-name").value = "";
    await refreshClips();
  } catch (error) {
    toast(String(error), "err");
  } finally {
    await refreshStatus();
  }
}

async function startReplay() {
  try {
    renderStatus(await api("start_replay"));
    toast("Replay capture started", "ok");
  } catch (error) {
    toast(String(error), "err");
  }
}

async function stopCapture() {
  try {
    renderStatus(await api("stop_capture"));
    toast("Capture stopped", "ok");
  } catch (error) {
    toast(String(error), "err");
  }
}

async function applySettings(event) {
  event.preventDefault();
  const fps = Number($("set-fps").value);
  const bitrateKbps = Number($("set-bitrate").value);

  try {
    renderStatus(await api("reconfigure", { fps, bitrateKbps }));
    toast("Settings applied", "ok");
    await refreshConfig();
  } catch (error) {
    toast(String(error), "err");
  }
}

async function revealClip(path) {
  try {
    await api("reveal_clip", { path });
  } catch (error) {
    toast(String(error), "err");
  }
}

async function openClipsDir() {
  try {
    await api("open_clips_dir");
  } catch (error) {
    toast(String(error), "err");
  }
}

function setSourceButtonsDisabled(disabled) {
  document.querySelectorAll("[data-use-source]").forEach((button) => {
    button.disabled = disabled;
  });
}

/* Switching restarts the engine's pipeline; the engine answers after it has
   validated the source, so a failed switch keeps the previous one running. */
async function useSource(sourceId) {
  if (!state.online) {
    toast("Engine offline. Start clipcore-engine first.", "err");
    return;
  }
  if (state.switchingSource) return;

  state.switchingSource = true;
  setSourceButtonsDisabled(true);
  try {
    renderStatus(await api("set_source", { sourceId }));
    toast(`Fuente activa: ${sourceId}`, "ok");
    await refreshActiveSource();
    await refreshConfig();
  } catch (error) {
    toast(String(error), "err");
  } finally {
    state.switchingSource = false;
    setSourceButtonsDisabled(false);
  }
}

/* ── Navigation ──────────────────────────────────────────── */

function switchView(view) {
  state.view = view;

  document.querySelectorAll(".nav-item").forEach((item) => {
    item.classList.toggle("active", item.dataset.view === view);
  });
  document.querySelectorAll(".view").forEach((section) => {
    section.classList.toggle("active", section.id === `view-${view}`);
  });

  const [title, subtitle] = viewCopy[view] || viewCopy.dashboard;
  $("view-title").textContent = title;
  $("view-subtitle").textContent = subtitle;

  if (view === "library") refreshClips();
}

/* ── Wiring ──────────────────────────────────────────────── */

document.querySelectorAll(".nav-item").forEach((item) => {
  item.addEventListener("click", () => switchView(item.dataset.view));
});

document.querySelectorAll("[data-view-link]").forEach((item) => {
  item.addEventListener("click", () => switchView(item.dataset.viewLink));
});

$("btn-start").addEventListener("click", startReplay);
$("btn-stop").addEventListener("click", stopCapture);
$("btn-save").addEventListener("click", saveReplay);
$("btn-quick-save").addEventListener("click", saveReplay);
$("btn-retry").addEventListener("click", poll);
$("btn-refresh-library").addEventListener("click", refreshClips);
$("btn-open-folder").addEventListener("click", openClipsDir);
$("settings-form").addEventListener("submit", applySettings);

document.addEventListener("click", (event) => {
  const reveal = event.target.closest("[data-reveal]");
  if (reveal) revealClip(reveal.dataset.reveal);

  const use = event.target.closest("[data-use-source]");
  if (use) useSource(use.dataset.useSource);
});

document.addEventListener("keydown", (event) => {
  if (event.ctrlKey && event.shiftKey && event.key === "F9") {
    event.preventDefault();
    saveReplay();
  }
});

refreshConnectionInfo();
refreshClips();
poll();
setInterval(poll, 1500);
