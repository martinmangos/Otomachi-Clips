const invoke = window.__TAURI__?.core?.invoke;
const convertFileSrc = window.__TAURI__?.core?.convertFileSrc;

const $ = (id) => document.getElementById(id);

const state = {
  status: null,
  config: null,
  sources: [],
  encoders: [],
  activeSource: null,
  switchingSource: false,
  clips: [],
  player: null,
  view: "dashboard",
  online: false,
  polling: false,
  loadedOnce: false,
};

/* Codec names: [dashboard, settings select]. */
const CODEC_LABELS = {
  h264: ["H.264", "H.264"],
  hevc: ["HEVC", "HEVC (H.265)"],
  av1: ["AV1", "AV1"],
};
const CODEC_EXTENSIONS = { hevc: "HEVC Video Extensions", av1: "AV1 Video Extension" };

/* Resolves the pending confirmation dialog, if any. */
let pendingConfirm = null;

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
    $("stat-encoder").textContent = "Encoder: —";
    $("engine-problem").hidden = true;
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
    refreshEncoders();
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
  $("btn-shutdown").disabled = !online;
}

function renderStatus(status) {
  state.status = status;

  $("stat-state").textContent = status.state === "Recovering" ? "Recovering capture…" : status.state;
  $("stat-recording").textContent = status.is_recording ? "Recording into buffer" : "Capture idle";
  $("stat-fps").textContent = `${status.fps} FPS`;
  $("stat-bitrate").textContent = `${(status.bitrate_kbps / 1000).toFixed(1)} Mbps`;
  $("stat-duration").textContent = fmtDuration(status.replay_duration_seconds);
  $("stat-encoder").textContent = status.encoder
    ? `Encoder: ${status.codec ? `${(CODEC_LABELS[status.codec] || [status.codec])[0]} · ` : ""}${status.encoder} (${status.encoder_hardware ? "hardware" : "CPU"})`
    : "Encoder: —";
  const problem = $("engine-problem");
  problem.textContent = status.last_error || "";
  problem.hidden = !status.last_error;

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
    renderCodecSelect();
  } catch {
    // The engine may be offline; settings stay at their last values.
  }
}

/* Lists only codecs with a hardware encoder; the configured one is always shown so the select never lies. */
function renderCodecSelect() {
  const select = $("set-codec");
  const current = state.config?.video_codec || "h264";
  select.innerHTML = "";
  for (const [codec, [, label]] of Object.entries(CODEC_LABELS)) {
    const hardware = state.encoders.find((e) => e.codec === codec && e.hardware);
    if (!hardware && codec !== current) continue;
    const option = document.createElement("option");
    option.value = codec;
    option.textContent = `${label} — ${hardware ? hardware.name : "sin encoder hardware"}`;
    select.appendChild(option);
  }
  select.value = current;
  select.disabled = !state.online || select.options.length === 0;
}

async function refreshEncoders() {
  try {
    state.encoders = await api("get_encoders");
    renderCodecSelect();
  } catch {
    // ignore while offline
  }
}

async function refreshAutostart() {
  try {
    const enabled = await api("get_autostart");
    $("set-autostart-win").checked = Boolean(enabled);
  } catch {
    // ignore
  }
}

async function toggleAutostart(event) {
  const checkbox = event.target;
  const want = checkbox.checked;
  checkbox.disabled = true;
  try {
    const isNow = await api("set_autostart", { enabled: want });
    checkbox.checked = Boolean(isNow);
    toast(isNow ? "ClipCore arrancará con Windows" : "Autoarranque desactivado", "ok");
  } catch (error) {
    checkbox.checked = !want;
    toast(`Error al configurar autoarranque: ${error}`, "err");
  } finally {
    checkbox.disabled = false;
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
    row.dataset.play = clip.id;
    row.title = "Reproducir";
    row.innerHTML = `
      <div class="clip-thumb">▶</div>
      <div class="clip-main">
        <div class="clip-name">${esc(basename(clip.file_path))}</div>
        <div class="clip-meta">${esc(clip.resolution)} · ${esc(clip.fps)} fps · ${esc(fmtDate(clip.created_at))}</div>
      </div>
      <div class="clip-actions">
        <button class="btn ghost small" data-reveal="${esc(clip.file_path)}">Show</button>
        <button class="btn ghost small danger" data-delete="${esc(clip.id)}">Borrar</button>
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
  const codec = $("set-codec").value || null;
  const codecChanged = codec && codec !== (state.config?.video_codec || "h264");

  try {
    renderStatus(await api("reconfigure", { fps, bitrateKbps, codec }));
    toast(
      codecChanged
        ? `Códec cambiado a ${CODEC_LABELS[codec][0]}: captura reiniciada y buffer vaciado`
        : "Settings applied",
      "ok",
    );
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

/* ── Player ──────────────────────────────────────────────── */

function fmtBytes(bytes) {
  const units = ["B", "KiB", "MiB", "GiB"];
  let value = Number(bytes);
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

/* Truncates like the native video controls, so both show the same duration. */
function fmtClock(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "—";
  const total = Math.floor(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const secs = String(total % 60).padStart(2, "0");
  return hours ? `${hours}:${String(minutes).padStart(2, "0")}:${secs}` : `${minutes}:${secs}`;
}

/* Duration from the metadata row (nanoseconds). Used until the video reports its own. */
function clipSpanSeconds(clip) {
  return (Number(clip.end_timestamp) - Number(clip.start_timestamp)) / 1e9;
}

function setPlayerMessage(text) {
  const node = $("player-message");
  node.textContent = text || "";
  node.hidden = !text;
}

/* Stops playback and drops the video's file handle so the clip can be deleted. */
function releasePlayerVideo() {
  const video = $("player-video");
  video.pause();
  video.removeAttribute("src");
  video.load();
  delete video.dataset.clipId;
}

function openPlayer(id) {
  const clip = state.clips.find((item) => item.id === id);
  if (!clip) return;

  releasePlayerVideo();
  state.player = clip;
  $("player-title").textContent = basename(clip.file_path);
  $("fact-duration").textContent = fmtClock(clipSpanSeconds(clip));
  $("fact-resolution").textContent = clip.resolution || "—";
  $("fact-fps").textContent = clip.fps ? `${clip.fps} (configurado)` : "—";
  $("fact-size").textContent = "…";
  $("fact-created").textContent = fmtDate(clip.created_at);
  $("player-modal").hidden = false;

  const video = $("player-video");
  if (!clip.file_path.toLowerCase().endsWith(".mp4")) {
    video.hidden = true;
    setPlayerMessage("Formato antiguo (.clip): este clip no es reproducible. Solo los clips MP4 del motor real se pueden reproducir.");
  } else if (!convertFileSrc) {
    video.hidden = true;
    setPlayerMessage("Reproductor no disponible: abre la aplicación de escritorio.");
  } else {
    video.hidden = false;
    setPlayerMessage("");
    video.dataset.clipId = clip.id;
    video.src = convertFileSrc(clip.file_path);
  }

  loadClipSize(clip.id);
}

function closePlayer() {
  releasePlayerVideo();
  $("player-modal").hidden = true;
  state.player = null;
}

async function loadClipSize(id) {
  try {
    const info = await api("clip_file_info", { id });
    if (state.player?.id === id) $("fact-size").textContent = fmtBytes(info.size_bytes);
  } catch {
    if (state.player?.id === id) $("fact-size").textContent = "no disponible";
  }
}

/* ── Confirmation dialog (in-app; window.confirm is not used) ── */

function askConfirm(message, title = "Borrar clip", okLabel = "Borrar") {
  if (pendingConfirm) pendingConfirm(false);
  $("confirm-title").textContent = title;
  $("confirm-ok").textContent = okLabel;
  $("confirm-message").textContent = message;
  $("confirm-dialog").hidden = false;
  $("confirm-ok").focus();
  return new Promise((resolve) => {
    pendingConfirm = resolve;
  });
}

function settleConfirm(answer) {
  const resolve = pendingConfirm;
  pendingConfirm = null;
  $("confirm-dialog").hidden = true;
  resolve?.(answer);
}

/* Deletes the row and the clip's files. Works with the engine offline: it only touches the database and the clip folder. */
async function deleteClip(id) {
  const clip = state.clips.find((item) => item.id === id);
  if (!clip) return;

  const confirmed = await askConfirm(
    `Se borrará "${basename(clip.file_path)}" de la biblioteca y sus ficheros del disco. No se puede deshacer.`,
  );
  if (!confirmed) return;

  // Release the video before deleting: an open file cannot be removed on Windows.
  if (state.player?.id === id) closePlayer();

  try {
    const result = await api("delete_clip", { id });
    const kept = result.skipped_files.length;
    const note = kept ? ` · ${kept} fichero(s) fuera de la carpeta de clips no se tocaron` : "";
    toast(`Clip borrado (${result.removed_files} fichero(s))${note}`, "ok");
  } catch (error) {
    toast(String(error), "err");
  }
  await refreshClips();
}

/* Stops the engine process (replay capture ends). The next poll shows it offline. */
async function shutdownEngine() {
  const confirmed = await askConfirm(
    "Se detendrá el motor y dejará de capturar el replay. Podrás volver a iniciarlo abriendo ClipCore de nuevo.",
    "Detener motor",
    "Detener",
  );
  if (!confirmed) return;

  try {
    await api("shutdown_engine");
    toast("Motor detenido", "ok");
  } catch (error) {
    toast(String(error), "err");
  }
  await poll();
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
  if (view === "settings") {
    refreshConfig();
    refreshAutostart();
  }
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
$("set-autostart-win").addEventListener("change", toggleAutostart);

$("player-reveal").addEventListener("click", () => {
  if (state.player) revealClip(state.player.file_path);
});
$("player-delete").addEventListener("click", () => {
  if (state.player) deleteClip(state.player.id);
});
$("player-video").addEventListener("loadedmetadata", () => {
  const video = $("player-video");
  if (video.dataset.clipId !== state.player?.id) return;
  $("fact-duration").textContent = fmtClock(video.duration);
  if (video.videoWidth && video.videoHeight) {
    $("fact-resolution").textContent = `${video.videoWidth}×${video.videoHeight}`;
  }
});
$("player-video").addEventListener("error", async () => {
  const video = $("player-video");
  const id = video.dataset.clipId;
  if (!video.getAttribute("src") || id !== state.player?.id) return;
  video.hidden = true;
  setPlayerMessage("No se pudo reproducir este clip. El fichero puede estar incompleto o dañado.");
  // HEVC/AV1 need a Microsoft Store extension to decode; say so when that is the clip's codec.
  try {
    const { codec } = await api("clip_file_info", { id });
    if (CODEC_EXTENSIONS[codec] && state.player?.id === id) {
      setPlayerMessage(
        `Este clip es ${CODEC_LABELS[codec][0]}; instala la extensión «${CODEC_EXTENSIONS[codec]}» de Microsoft Store para reproducirlo. Puedes abrirlo desde «Mostrar en carpeta».`,
      );
    }
  } catch {
    // keep the generic message
  }
});
document.querySelectorAll("[data-close-player]").forEach((node) => {
  node.addEventListener("click", closePlayer);
});
$("btn-shutdown").addEventListener("click", shutdownEngine);
$("confirm-ok").addEventListener("click", () => settleConfirm(true));
$("confirm-cancel").addEventListener("click", () => settleConfirm(false));
document.querySelectorAll("[data-confirm-cancel]").forEach((node) => {
  node.addEventListener("click", () => settleConfirm(false));
});

document.addEventListener("click", (event) => {
  const reveal = event.target.closest("[data-reveal]");
  if (reveal) {
    revealClip(reveal.dataset.reveal);
    return;
  }

  const remove = event.target.closest("[data-delete]");
  if (remove) {
    deleteClip(remove.dataset.delete);
    return;
  }

  const use = event.target.closest("[data-use-source]");
  if (use) {
    useSource(use.dataset.useSource);
    return;
  }

  const play = event.target.closest("[data-play]");
  if (play) openPlayer(play.dataset.play);
});

// Ctrl+Shift+F9 is a global hotkey handled by the engine (ADR-013); only
// Escape is handled here, to close the confirm dialog or the player.
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    if (pendingConfirm) settleConfirm(false);
    else if (state.player) closePlayer();
  }
});

refreshConnectionInfo();
refreshAutostart();
refreshClips();
poll();
setInterval(poll, 1500);
