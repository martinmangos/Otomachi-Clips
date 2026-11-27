const invoke = window.__TAURI__?.core?.invoke;
const convertFileSrc = window.__TAURI__?.core?.convertFileSrc;

const $ = (id) => document.getElementById(id);

const state = {
  status: null,
  config: null,
  sources: [],
  encoders: [],
  encodersLoaded: false,
  devices: [],
  activeSource: null,
  clips: [],
  uploads: {},
  player: null,
  view: "dashboard",
  online: false,
  polling: false,
  loadedOnce: false,
  lastClipsSaved: null,
  capturingHotkey: false,
};

const CODEC_LABELS = {
  h264: ["H.264", "H.264"],
  hevc: ["HEVC", "HEVC (H.265)"],
  av1: ["AV1", "AV1"],
};
const CODEC_EXTENSIONS = { hevc: "HEVC Video Extensions", av1: "AV1 Video Extension" };
const STATE_LABELS = {
  Capturing: "Capturando",
  Ready: "Listo",
  Recovering: "Recuperando la captura…",
  Failed: "Error",
  Stopped: "Detenido",
};

/* Settings controls that need the engine (autostart and the two desktop prefs do not). */
const ENGINE_CONTROLS = [
  "s-replay", "s-duration", "s-hotkey", "s-quality", "s-fps", "s-bitrate", "s-resolution",
  "s-codec", "s-screen", "s-windows", "s-sysaudio", "s-mic", "s-micdev",
  "btn-folder", "btn-folder-reset",
];

/* Resolves the pending confirmation dialog, if any. */
let pendingConfirm = null;

const viewCopy = {
  dashboard: ["Inicio", "Guarda los últimos segundos de tu partida con un atajo."],
  library: ["Clips", "Todos los clips guardados, del más reciente al más antiguo."],
  settings: ["Ajustes", "Los cambios se aplican al instante."],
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

/* 30 -> "30 s", 120 -> "2 min", 90 -> "1 min 30 s". */
function fmtDuration(seconds) {
  const total = Math.round(Number(seconds) || 0);
  const minutes = Math.floor(total / 60);
  const rest = total % 60;
  if (minutes === 0) return `${rest} s`;
  return rest ? `${minutes} min ${rest} s` : `${minutes} min`;
}

function fmtDate(nanos) {
  if (!nanos) return "fecha desconocida";
  const date = new Date(Number(nanos) / 1e6);
  if (Number.isNaN(date.getTime())) return "fecha desconocida";
  return date.toLocaleString("es", {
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

/* Inline feedback next to a setting (aria-live). */
function fb(key, message, kind = "") {
  const node = $(`fb-${key}`);
  if (!node) return;
  node.textContent = message;
  node.className = `fb ${kind}`;
  clearTimeout(node.timer);
  if (kind === "ok") {
    node.timer = setTimeout(() => {
      node.textContent = "";
    }, 2500);
  }
}

async function api(command, args) {
  if (!invoke) {
    throw new Error("API de Tauri no disponible. Abre la aplicación de escritorio, no el HTML.");
  }
  return invoke(command, args);
}

/* ── Connection & status ─────────────────────────────────── */

function setOnline(online) {
  const wasOnline = state.online;
  state.online = online;

  $("engine-dot").className = `dot ${online ? "online" : "offline"}`;
  $("engine-label").textContent = online ? "Motor conectado" : "Motor sin conexión";

  if (!online) {
    state.loadedOnce = false;
    state.status = null;
    state.lastClipsSaved = null;
    state.activeSource = null;
    renderDashboard();
  }

  if (online && !wasOnline && !state.loadedOnce) {
    state.loadedOnce = true;
    refreshAll();
  }

  updateEnabled();
}

function updateEnabled() {
  const recording = Boolean(state.status?.is_recording);
  $("btn-save").disabled = !state.online || !recording;
  $("btn-shutdown").disabled = !state.online;
  for (const id of ENGINE_CONTROLS) {
    const node = $(id);
    if (node && id !== "s-codec" && id !== "s-screen") node.disabled = !state.online;
  }
  $("s-codec").disabled = !state.online || $("s-codec").options.length === 0;
  $("s-screen").disabled = !state.online || $("s-screen").options.length === 0;
  $("s-micdev").disabled = !state.online || !$("s-mic").checked;
}

function renderStatus(status) {
  state.status = status;
  renderDashboard();
  $("info-state").textContent = STATE_LABELS[status.state] || status.state;
  renderInUse();
  updateEnabled();

  // A clip saved by the hotkey or the tray: refresh the lists.
  const saved = status.clips_saved;
  if (typeof saved === "number") {
    if (state.lastClipsSaved !== null && saved > state.lastClipsSaved) refreshClips();
    state.lastClipsSaved = saved;
  }
}

const AUTO_SOURCE = "auto";

function sourceName(id) {
  if (id === AUTO_SOURCE) return "Juego automático";
  const name = state.sources.find((item) => item.id === id)?.name;
  if (name) return name;
  return id?.startsWith("process:") ? `Ventana: ${id.slice(8)} (cerrada)` : id || "";
}

/* "Pantalla 1, 1920×1080 60 fps, HEVC (NVIDIA HEVC Encoder MFT)". */
function recordingSummary(status) {
  const active = state.activeSource;
  const name = sourceName(active?.source_id || state.config?.capture_source_id);
  const size = active && active.width > 0 && active.height > 0 ? `${active.width}×${active.height} ` : "";
  const parts = [name || "pantalla", `${size}${status.fps} fps`];
  if (status.codec) {
    const label = (CODEC_LABELS[status.codec] || [status.codec])[0];
    parts.push(status.encoder ? `${label} (${status.encoder})` : label);
  }
  return parts.join(", ");
}

function problemList(status) {
  if (!state.online || !status) {
    return ["No hay conexión con el motor. Pulsa «Reconectar» o vuelve a abrir OtomachiClips."];
  }
  const problems = [];
  if (status.last_error) problems.push(status.last_error);
  if (status.last_save_error) problems.push(`No se pudo guardar el último clip: ${status.last_save_error}`);
  if (status.warning) problems.push(status.warning);
  if (status.hotkey && status.hotkey_registered === false) {
    problems.push("El atajo no está activo: elige otro en Ajustes.");
  }
  return problems;
}

function renderDashboard() {
  const status = state.status;
  const on = Boolean(status && (status.is_recording || status.state === "Recovering"));
  const recovering = status?.state === "Recovering";

  $("hero-dot").className = `dot ${on ? (recovering ? "warn" : "online") : "offline"}`;
  $("hero-title").textContent = on ? "Instant Replay activado" : "Instant Replay desactivado";
  $("hero-recording").textContent = !status
    ? "Motor sin conexión."
    : recovering
      ? "Recuperando la captura…"
      : on
        ? `Grabando: ${recordingSummary(status)}`
        : "La captura está detenida. Actívala en Ajustes.";
  $("hero-hotkey").textContent =
    status && status.hotkey && status.hotkey_registered !== false
      ? `Pulsa ${status.hotkey} para guardar los últimos ${fmtDuration(status.replay_duration_seconds)}.`
      : "";

  const problems = problemList(status);
  const box = $("problems");
  box.innerHTML = problems.map((text) => `<div class="problem" role="alert">${esc(text)}</div>`).join("");
}

async function refreshStatus() {
  try {
    renderStatus(await api("engine_status"));
    setOnline(true);
  } catch {
    setOnline(false);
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

async function refreshAll() {
  await Promise.all([refreshSources(), refreshEncoders(), refreshDevices()]);
  await refreshConfig();
  refreshClips();
  refreshConnectionInfo();
}

/* ── Config, sources, devices, clips ─────────────────────── */

async function refreshConfig() {
  try {
    // The engine may have been offline at startup: retry until the list arrives.
    if (!state.encodersLoaded) await refreshEncoders();
    state.config = await api("get_config");
    renderSettings();
    renderDashboard();
  } catch {
    // The engine may be offline; settings stay at their last values.
  }
}

async function refreshEncoders() {
  try {
    state.encoders = await api("get_encoders");
    state.encodersLoaded = true;
  } catch {
    // ignore while offline
  }
}

async function refreshDevices() {
  try {
    state.devices = await api("get_audio_devices");
  } catch {
    // ignore while offline
  }
}

async function refreshSources() {
  try {
    state.sources = await api("get_sources");
  } catch {
    // ignore while offline
  }
}

async function refreshActiveSource() {
  try {
    state.activeSource = await api("get_active_source");
    renderDashboard();
  } catch {
    // ignore while offline
  }
}

async function refreshConnectionInfo() {
  try {
    const info = await api("connection_info");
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
    state.uploads = await api("list_uploads");
  } catch {
    state.clips = state.clips || [];
  }
  $("library-count").textContent = String(state.clips.length);
  $("library-count").toggleAttribute("data-zero", state.clips.length === 0);
  renderClips();
}

function renderClips() {
  renderClipContainer($("recent-clips"), state.clips.slice(0, 5));
  renderClipContainer($("library-list"), state.clips);
}

// Thumbnail = same path with .jpg. Old clips have none: the img hides itself
// on error and the play glyph behind it shows.
function thumbHtml(clip) {
  if (!convertFileSrc || !/\.(mp4|clip)$/i.test(clip.file_path)) return "";
  const src = convertFileSrc(clip.file_path.replace(/\.[^.\\/]+$/, ".jpg"));
  return `<img src="${esc(src)}" alt="" loading="lazy" onerror="this.remove()">`;
}

function renderClipContainer(container, clips) {
  container.innerHTML = "";
  container.classList.toggle("empty", clips.length === 0);

  if (clips.length === 0) {
    container.textContent = "Aún no hay clips. Pulsa tu atajo durante una partida.";
    return;
  }

  for (const clip of clips) {
    const row = document.createElement("div");
    row.className = "clip-row";
    row.dataset.play = clip.id;
    row.title = "Reproducir";
    row.innerHTML = `
      <div class="clip-thumb">&#xE768;${thumbHtml(clip)}</div>
      <div class="clip-main">
        <div class="clip-name">${state.uploads[clip.id] ? `<span class="ico" title="Subido">&#xE753;</span> ` : ""}${esc(basename(clip.file_path))}</div>
        <div class="clip-meta">${esc(clip.resolution)} · ${esc(clip.fps)} fps · ${esc(fmtDate(clip.created_at))}</div>
      </div>
      <div class="clip-actions">
        ${state.uploads[clip.id]
          ? `<button class="btn ghost small" data-copy="${esc(clip.id)}">Copiar enlace</button>`
          : `<button class="btn ghost small" data-upload="${esc(clip.id)}">Subir</button>`}
        <button class="btn ghost small" data-reveal="${esc(clip.file_path)}">Mostrar</button>
        <button class="btn ghost small danger" data-delete="${esc(clip.id)}">Borrar</button>
      </div>
    `;
    container.appendChild(row);
  }
}

/* ── Settings screen ─────────────────────────────────────── */

function fillSelect(select, value, label) {
  if (![...select.options].some((option) => option.value === value)) {
    const option = document.createElement("option");
    option.value = value;
    option.textContent = label;
    option.dataset.extra = "1";
    select.appendChild(option);
  }
  select.value = value;
}

function dropExtras(select) {
  select.querySelectorAll("option[data-extra]").forEach((option) => option.remove());
}

/* Draws every control from the engine's config; this is also how a rejected change reverts. */
function renderSettings() {
  const config = state.config;
  if (!config) return;

  $("s-replay").checked = Boolean(config.replay_enabled);
  dropExtras($("s-duration"));
  fillSelect($("s-duration"), String(config.replay_duration_seconds), fmtDuration(config.replay_duration_seconds));
  if (!state.capturingHotkey) $("s-hotkey").textContent = config.hotkey || "Sin atajo";

  $("s-quality").value = config.quality_preset || "equilibrado";
  $("view-settings").classList.toggle("is-custom", config.quality_preset === "personalizado");
  dropExtras($("s-fps"));
  fillSelect($("s-fps"), String(config.target_fps), `${config.target_fps}`);
  $("s-bitrate").value = Math.round(config.target_bitrate_kbps / 1000);
  $("s-resolution").value = config.output_resolution || "native";
  renderCodecSelect();
  renderScreenSelect();
  renderInUse();

  $("s-sysaudio").checked = Boolean(config.system_audio_enabled);
  $("s-mic").checked = Boolean(config.mic_enabled);
  renderMicSelect();
  $("s-folder").textContent = config.output_path || "—";
  updateEnabled();
}

const VENDOR_LABELS = { Nvenc: "NVENC", Amf: "AMD", Intel: "Intel QSV" };

/* OBS-style label of one encoder entry, without the adapter. */
function encoderLabel(e) {
  const codec = (CODEC_LABELS[e.codec] || [e.codec])[0];
  if (!e.hardware) return `Software (${codec}, usa CPU)`;
  return `Hardware (${VENDOR_LABELS[e.vendor] || e.name}, ${codec})`;
}

/* "Automático" plus one option per selectable encoder; the GPU name is appended to hardware entries when the PC has several GPUs. */
function renderCodecSelect() {
  const select = $("s-codec");
  const current = state.config?.video_encoder || "auto";
  const entries = state.encoders.filter((e) => e.id);
  /* Name the GPU on every hardware entry when the PC has more than one. */
  const multiGpu = new Set(entries.filter((e) => e.hardware && e.adapter).map((e) => e.adapter)).size > 1;
  select.innerHTML = "";
  const add = (value, text) => {
    const option = document.createElement("option");
    option.value = value;
    option.textContent = text;
    select.appendChild(option);
  };
  add("auto", "Automático (recomendado)");
  for (const e of entries) {
    const label = encoderLabel(e);
    add(e.id, multiGpu && e.hardware && e.adapter ? `${label} — ${e.adapter}` : label);
  }
  if (!entries.some((e) => e.id === current) && current !== "auto") add(current, "Encoder no disponible (se usa el automático)");
  select.value = current;
}

/* "Hardware (AMD, H.264) — AMD Radeon(TM) Graphics · ruta GPU"; pure, so it is testable. */
function inUseEncoder(status, encoders) {
  if (!status?.encoder) return "—";
  const codec = status.codec || "h264";
  const sdk = /SDK/.test(status.encoder);
  const entry = sdk
    ? encoders.find((e) => e.vendor === "Nvenc" && e.hardware && e.codec === codec)
    : encoders.find((e) => e.name === status.encoder && e.hardware === Boolean(status.encoder_hardware));
  const base = entry ? encoderLabel(entry) : encoderLabel({ codec, hardware: Boolean(status.encoder_hardware), name: status.encoder, vendor: "" });
  if (!status.encoder_hardware) return base;
  const gpu = status.encoder_adapter ? ` — ${status.encoder_adapter}` : "";
  const via = sdk ? " · SDK" : "";
  return `${base}${gpu}${via}${status.gpu_path == null ? "" : status.gpu_path ? " · ruta GPU" : " · ruta CPU"}`;
}

/* "Pantalla 1 — LG" or "game.exe — title"; "—" when nothing is being captured. */
function inUseTarget(status) {
  return status?.encoder && status.capture_target ? status.capture_target : "—";
}

function renderInUse() {
  const status = state.status;
  const warning = status?.warning && /video encoder/i.test(status.warning) ? ` ⚠ ${status.warning}` : "";
  $("inuse-codec").textContent = `En uso: ${inUseEncoder(status, state.encoders)}${warning}`;
  $("inuse-screen").textContent = `En uso: ${inUseTarget(status)}`;
}

/* Monitors first; windows only on request (or when one is already the source). */
function renderScreenSelect() {
  const select = $("s-screen");
  const current = state.config?.capture_source_id;
  const isMonitor = (item) => item.kind === "Monitor";
  const currentIsWindow = state.sources.some((item) => item.id === current && !isMonitor(item));
  const showWindows = $("s-windows").checked || currentIsWindow;
  if (currentIsWindow) $("s-windows").checked = true;
  select.innerHTML = "";
  const addGroup = (label, items) => {
    if (items.length === 0) return;
    const group = document.createElement("optgroup");
    group.label = label;
    for (const item of items) {
      const option = document.createElement("option");
      option.value = item.id;
      /* Monitor names already carry the resolution and refresh rate. */
      option.textContent = item.name;
      group.appendChild(option);
    }
    select.appendChild(group);
  };
  addGroup("Pantallas", state.sources.filter(isMonitor));
  addGroup("Automático", [{ id: AUTO_SOURCE, name: "Juego automático" }]);
  if (showWindows) addGroup("Ventanas", state.sources.filter((item) => !isMonitor(item)));
  if (current && ![...select.options].some((option) => option.value === current)) {
    fillSelect(select, current, sourceName(current));
  } else if (current) {
    select.value = current;
  }
}

function renderMicSelect() {
  const select = $("s-micdev");
  const current = state.config?.mic_device_id || "";
  select.innerHTML = "";
  const base = document.createElement("option");
  base.value = "";
  base.textContent = "Predeterminado";
  select.appendChild(base);
  for (const device of state.devices.filter((item) => item.kind === "capture")) {
    const option = document.createElement("option");
    option.value = device.id;
    option.textContent = device.name;
    select.appendChild(option);
  }
  if (![...select.options].some((option) => option.value === current)) {
    fillSelect(select, current, "Dispositivo no disponible");
  }
  select.value = current;
}

/* Sends one change; on failure shows the engine's message and redraws from the engine's values. */
async function applyPatch(patch, key) {
  fb(key, "Guardando…");
  try {
    renderStatus(await api("update_settings", { patch }));
    await refreshConfig();
    fb(key, "Guardado", "ok");
    return true;
  } catch (error) {
    fb(key, String(error), "err");
    await refreshConfig();
    return false;
  }
}

async function toggleReplay(event) {
  const want = event.target.checked;
  fb("replay", "Guardando…");
  try {
    renderStatus(await api(want ? "start_replay" : "stop_capture"));
    await refreshConfig();
    fb("replay", "Guardado", "ok");
  } catch (error) {
    fb("replay", String(error), "err");
    await refreshConfig();
  }
}

async function changeScreen(event) {
  const sourceId = event.target.value;
  fb("screen", "Cambiando pantalla…");
  try {
    renderStatus(await api("set_source", { sourceId }));
    await refreshConfig();
    await refreshActiveSource();
    fb("screen", "Guardado", "ok");
  } catch (error) {
    fb("screen", String(error), "err");
    await refreshConfig();
  }
}

/* ── Hotkey capture ──────────────────────────────────────── */

/* Pure: modifiers + main key of a keydown. key is null for modifier-only or unsupported keys. */
function hotkeyParts(event) {
  const mods = [];
  if (event.ctrlKey) mods.push("Ctrl");
  if (event.altKey) mods.push("Alt");
  if (event.shiftKey) mods.push("Shift");
  if (event.metaKey) mods.push("Win");
  const code = event.code || "";
  let key = null;
  if (/^Key[A-Z]$/.test(code)) key = code.slice(3);
  else if (/^Digit[0-9]$/.test(code)) key = code.slice(5);
  else if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) key = code;
  return { mods, key };
}

function startHotkeyCapture() {
  state.capturingHotkey = true;
  $("s-hotkey").textContent = "Pulsa la combinación…";
  $("s-hotkey").classList.add("capturing");
  fb("hotkey", "");
}

function endHotkeyCapture() {
  state.capturingHotkey = false;
  $("s-hotkey").classList.remove("capturing");
  $("s-hotkey").textContent = state.config?.hotkey || "Sin atajo";
}

async function onHotkeyKey(event) {
  if (!state.capturingHotkey) return;
  if (event.key === "Tab") {
    endHotkeyCapture();
    return;
  }
  event.preventDefault();
  if (event.key === "Escape") {
    endHotkeyCapture();
    return;
  }
  const { mods, key } = hotkeyParts(event);
  if (!key) {
    if (!["Control", "Alt", "Shift", "Meta"].includes(event.key)) {
      fb("hotkey", "Tecla no válida: usa A-Z, 0-9 o F1-F24.", "err");
    }
    return;
  }
  if (mods.length === 0) {
    fb("hotkey", "Añade Ctrl, Alt, Mayús o Win.", "err");
    return;
  }
  const combo = [...mods, key].join("+");
  endHotkeyCapture();
  $("s-hotkey").textContent = combo;
  await applyPatch({ hotkey: combo }, "hotkey");
}

/* ── Folder, autostart, desktop prefs ────────────────────── */

async function changeFolder() {
  fb("folder", "");
  try {
    const dir = await api("pick_folder");
    if (dir) await applyPatch({ output_dir: dir }, "folder");
  } catch (error) {
    fb("folder", String(error), "err");
  }
}

async function refreshAutostart() {
  try {
    $("s-autostart").checked = Boolean(await api("get_autostart"));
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
    fb("autostart", "Guardado", "ok");
  } catch (error) {
    checkbox.checked = !want;
    fb("autostart", String(error), "err");
  } finally {
    checkbox.disabled = false;
  }
}

async function refreshUiPrefs() {
  try {
    const prefs = await api("get_ui_prefs");
    $("s-overlay").checked = Boolean(prefs.overlay);
    $("s-sound").checked = Boolean(prefs.sound);
    $("s-volume").value = prefs.sound_volume;
    $("o-volume").value = prefs.sound_volume;
    $("s-up-host").value = prefs.upload_host || "";
    $("s-up-key").value = "";
    $("s-up-key").placeholder = prefs.upload_key_set ? "•••••••• (guardada)" : "mh_…";
    $("s-up-auto").checked = Boolean(prefs.upload_auto);
    syncSoundControls();
  } catch {
    // ignore
  }
}

function syncSoundControls() {
  const off = !$("s-sound").checked;
  $("s-volume").disabled = off;
  $("btn-sound-test").disabled = off;
}

async function saveUiPrefs(key) {
  try {
    await api("set_ui_prefs", { overlay: $("s-overlay").checked, sound: $("s-sound").checked, soundVolume: Number($("s-volume").value) });
    fb(key, "Guardado", "ok");
  } catch (error) {
    fb(key, String(error), "err");
    await refreshUiPrefs();
  }
}

async function saveUploadPrefs(key) {
  try {
    await api("set_upload_prefs", { host: $("s-up-host").value, apiKey: $("s-up-key").value, auto: $("s-up-auto").checked });
    fb(key, "Guardado", "ok");
    await refreshUiPrefs();
  } catch (error) {
    fb(key, String(error), "err");
  }
}

async function testUpload() {
  fb("up-test", "Probando…");
  try {
    fb("up-test", await api("test_upload", { host: $("s-up-host").value, apiKey: $("s-up-key").value }), "ok");
  } catch (error) {
    fb("up-test", String(error), "err");
  }
}

/* Uploads a clip (or just copies its link when already uploaded). */
async function uploadClip(id, button) {
  button.disabled = true;
  button.textContent = "Subiendo…";
  try {
    const info = await api("upload_clip", { id });
    state.uploads[id] = info.url;
    toast(`Enlace copiado: ${info.url}`, "ok");
  } catch (error) {
    toast(`No se pudo subir: ${error}`, "err");
  }
  renderClips();
}

async function copyLink(id) {
  try {
    await api("copy_text", { text: state.uploads[id] });
    toast("Enlace copiado", "ok");
  } catch (error) {
    toast(String(error), "err");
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
    toast("El motor no está conectado.", "err");
    return;
  }
  const duration = state.status?.replay_duration_seconds || 60;
  $("btn-save").disabled = true;
  try {
    const saved = await api("save_replay", { name: defaultClipName(), durationSeconds: duration });
    toast(`Clip guardado: ${basename(saved.path)}`, "ok");
    await refreshClips();
  } catch (error) {
    toast(String(error), "err");
  } finally {
    await refreshStatus();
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
    "Se detendrá el motor y dejará de capturar el replay. Podrás volver a iniciarlo abriendo OtomachiClips de nuevo.",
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
    refreshDevices().then(refreshConfig);
    refreshAutostart();
    refreshUiPrefs();
  }
}

/* ── Wiring ──────────────────────────────────────────────── */

document.querySelectorAll(".nav-item").forEach((item) => {
  item.addEventListener("click", () => switchView(item.dataset.view));
});

document.querySelectorAll("[data-view-link]").forEach((item) => {
  item.addEventListener("click", () => switchView(item.dataset.viewLink));
});

$("btn-save").addEventListener("click", saveReplay);
$("btn-retry").addEventListener("click", poll);
$("btn-refresh-library").addEventListener("click", refreshClips);
$("btn-open-folder").addEventListener("click", openClipsDir);
$("btn-folder-open").addEventListener("click", openClipsDir);
$("btn-folder").addEventListener("click", changeFolder);
$("btn-folder-reset").addEventListener("click", () => applyPatch({ output_dir: "" }, "folder"));

$("s-replay").addEventListener("change", toggleReplay);
$("s-duration").addEventListener("change", (e) => applyPatch({ replay_duration_seconds: Number(e.target.value) }, "duration"));
$("s-hotkey").addEventListener("click", startHotkeyCapture);
$("s-hotkey").addEventListener("keydown", onHotkeyKey);
$("s-hotkey").addEventListener("blur", () => {
  if (state.capturingHotkey) endHotkeyCapture();
});
$("s-quality").addEventListener("change", (e) => applyPatch({ quality_preset: e.target.value }, "quality"));
$("s-fps").addEventListener("change", (e) => applyPatch({ fps: Number(e.target.value) }, "fps"));
$("s-bitrate").addEventListener("change", (e) => {
  const mbps = Number(e.target.value);
  if (!Number.isFinite(mbps) || mbps < 1) {
    fb("bitrate", "Mínimo 1 Mbps.", "err");
    renderSettings();
    return;
  }
  applyPatch({ bitrate_kbps: Math.round(mbps * 1000) }, "bitrate");
});
$("s-resolution").addEventListener("change", (e) => applyPatch({ output_resolution: e.target.value }, "resolution"));
$("s-codec").addEventListener("change", (e) => applyPatch({ encoder: e.target.value }, "codec"));
$("s-screen").addEventListener("change", changeScreen);
$("s-windows").addEventListener("change", renderScreenSelect);
$("s-sysaudio").addEventListener("change", (e) => applyPatch({ system_audio_enabled: e.target.checked }, "sysaudio"));
$("s-mic").addEventListener("change", (e) => applyPatch({ mic_enabled: e.target.checked }, "mic"));
$("s-micdev").addEventListener("change", (e) => applyPatch({ mic_device_id: e.target.value }, "micdev"));
$("s-autostart").addEventListener("change", toggleAutostart);
$("s-overlay").addEventListener("change", () => saveUiPrefs("overlay"));
$("s-up-host").addEventListener("change", () => saveUploadPrefs("up-host"));
$("s-up-key").addEventListener("change", () => saveUploadPrefs("up-key"));
$("s-up-auto").addEventListener("change", () => saveUploadPrefs("up-auto"));
$("btn-up-test").addEventListener("click", async () => {
  await saveUploadPrefs("up-test");
  testUpload();
});
$("s-sound").addEventListener("change", () => {
  syncSoundControls();
  saveUiPrefs("sound");
});
$("s-volume").addEventListener("input", () => ($("o-volume").value = $("s-volume").value));
$("s-volume").addEventListener("change", () => saveUiPrefs("volume"));
$("btn-sound-test").addEventListener("click", () => api("play_test_sound", { volume: Number($("s-volume").value) }).catch(() => {}));

$("btn-shutdown").addEventListener("click", shutdownEngine);
$("confirm-ok").addEventListener("click", () => settleConfirm(true));
$("confirm-cancel").addEventListener("click", () => settleConfirm(false));

document.addEventListener("click", (event) => {
  const upload = event.target.closest("[data-upload]");
  if (upload) {
    uploadClip(upload.dataset.upload, upload);
    return;
  }

  const copy = event.target.closest("[data-copy]");
  if (copy) {
    copyLink(copy.dataset.copy);
    return;
  }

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

  const play = event.target.closest("[data-play]");
  if (play) openPlayer(play.dataset.play);
});

// The save hotkey is global and handled by the engine; only Escape is handled here.
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !state.capturingHotkey) {
    if (pendingConfirm) settleConfirm(false);
    else if (state.player) closePlayer();
  }
});

switchView("dashboard");
refreshConnectionInfo();
refreshClips();
poll();
setInterval(poll, 1500);
