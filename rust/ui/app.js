// ClipTool UI. Talks to the Rust side through Tauri commands and events.
const T = window.__TAURI__;
const invoke = T.core.invoke;
const fileUrl = (p) => T.core.convertFileSrc(p);
const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];

const state = { info: null, cfg: null, clips: [], view: "clips", current: null, selected: null, saving: false, lang: "de" };

// ---------------------------------------------------------------- language
// Texts of the interface. The Rust side (tray, notifications, errors) has its own table in i18n.rs.
const STR = {
  de: {
    nav_clips: "Clips", nav_settings: "Einstellungen",
    st_running: "Aufnahme läuft", st_starting: "Startet …", st_error: "Fehler", st_off: "Aufnahme aus",
    st_hint_off: "Starte die Aufnahme, damit {hk} Clips speichern kann.",
    st_hint_auto: "Startet von selbst, sobald ein Spiel läuft.",
    btn_save: "Clip speichern", btn_saving: "Speichere …", btn_start: "Aufnahme starten", btn_stop: "Stoppen",
    chip_secs: "letzte {s} s", clips_count: "{n} Clips · {size}", clips_count_one: "1 Clip · {size}",
    search: "Suchen", all_games: "Alle Spiele", other_game: "Sonstige", open_folder: "Clip-Ordner öffnen",
    empty_title: "Noch keine Clips",
    empty_hint: "Starte ein Spiel und drück {hk}, um die letzten {s} Sekunden zu speichern.",
    today: "Heute, {t}", yesterday: "Gestern, {t}",
    menu_play: "Abspielen", menu_copy: "Kopieren (für Discord)", menu_reveal: "Im Ordner zeigen",
    tip_back: "Zurück (Esc)", tip_copy: "Kopieren – in Discord mit Strg+V einfügen",
    p_reveal: "Im Ordner zeigen", p_rename: "Umbenennen", p_delete: "Löschen", tip_delete: "Löschen (Papierkorb)",
    tip_play: "Abspielen / Pause (Leertaste)", set_in: "Start", tip_in: "Zuschnitt beginnt hier (I)",
    set_out: "Ende", tip_out: "Zuschnitt endet hier (O)", tip_reset: "Zuschnitt zurücksetzen",
    sel: "{a} – {b} · {d} s", sel_hint: "Griffe ziehen zum Zuschneiden",
    export: "Zuschnitt speichern", exporting: "Speichere …", exported: "Gespeichert: {f}",
    rename_body: "Neuer Name", delete_body: "„{f}“ in den Papierkorb verschieben?", delete_ok: "Löschen",
    ok: "OK", cancel: "Abbrechen", close: "Schließen", error: "Fehler",
    saved_all: "", unsaved: "Ungespeicherte Änderungen", revert: "Verwerfen", apply: "Übernehmen",
    settings_saved: "Einstellungen gespeichert",
    g_general: "Allgemein", g_capture: "Clips", g_video: "Video", g_audio: "Audio",
    s_theme: "Design", theme_system: "Wie Windows", theme_dark: "Dunkel", theme_light: "Hell", theme_oled: "OLED", theme_nord: "Nord",
    s_lang: "Sprache", lang_auto: "Wie Windows",
    s_autogame: "Spiele automatisch erkennen", h_autogame: "Aufnahme startet mit dem Spiel und stoppt, wenn es beendet wird",
    s_start: "Beim Öffnen aufnehmen", h_start: "Aufnahme startet direkt mit ClipTool",
    s_sound: "Ton beim Speichern", h_sound: "Kurze Bestätigung im Spiel",
    s_autostart: "Mit Windows starten", h_autostart: "Startet unsichtbar im Infobereich",
    s_hotkey: "Hotkey", h_hotkey: "Speichert die letzten Sekunden", hotkey_press: "Taste drücken …",
    s_clip_len: "Clip-Länge", s_buffer: "Buffer", h_buffer: "Wie weit zurück aufgenommen wird",
    s_folder: "Speicherort",
    s_monitor: "Monitor", mon_auto: "Automatisch – Monitor des Spiels", mon_label: "Monitor {n} · {w}×{h}", mon_primary: " · Haupt",
    preview: "Vorschau",
    s_fps: "Bildrate", s_format: "Format",
    codec_h264: "H.264 – läuft überall", codec_hevc: "HEVC – kleinere Dateien", codec_av1: "AV1 – am kleinsten",
    s_encoder: "Encoder", enc_auto: "Automatisch", enc_cpu: "Prozessor (langsam)",
    s_quality: "Qualität", q_vhigh: "Sehr hoch", q_high: "Hoch", q_mid: "Mittel", q_low: "Niedrig",
    s_bitrate: "Max. Bitrate", bitrate_auto: "Automatisch", h_bitrate_auto: "Passt sich an Bildrate und Auflösung an", h_bitrate: "Obergrenze bei viel Bewegung",
    s_mouse: "Mauszeiger aufnehmen",
    s_game: "Spiel-Sound", h_game: "Alles, was du hörst", s_out: "Ausgabegerät", s_vol: "Lautstärke",
    s_mic: "Mikrofon", s_mic_dev: "Mikrofon-Gerät",
    dev_default: "Windows-Standard", dev_missing: "{d} (nicht gefunden)",
    s_debug: "Logs", logs: "Öffnen", version: "Version {v}",
    upd_available: "Version <b>{v}</b> ist verfügbar", upd_now: "Jetzt aktualisieren",
    upd_loading: "Lade Update … {p} %", upd_installing: "Update wird installiert …",
    g_updates: "Updates", s_upd_check: "Automatisch nach Updates suchen", h_upd_check: "Beim Start und alle 6 Stunden",
    upd_check_now: "Jetzt suchen", upd_checking: "Suche …", upd_none: "Neueste Version", upd_found: "Version {v} gefunden",
    upd_failed: "Update fehlgeschlagen: {e}", upd_ready: "Update geprüft und bereit",
    upd_confirm_title: "Update auf Version {v}", upd_later: "Später", upd_whats_new: "Neu",
    upd_confirm_body: "Eine neue Version von ClipTool ist da. Jetzt installieren? ClipTool startet danach neu.",
    upd_recording_warn: "Die laufende Aufnahme wird dafür beendet.",
  },
  en: {
    nav_clips: "Clips", nav_settings: "Settings",
    st_running: "Recording", st_starting: "Starting …", st_error: "Error", st_off: "Recording off",
    st_hint_off: "Start recording so {hk} can save clips.",
    st_hint_auto: "Starts on its own when a game runs.",
    btn_save: "Save clip", btn_saving: "Saving …", btn_start: "Start recording", btn_stop: "Stop",
    chip_secs: "last {s} s", clips_count: "{n} clips · {size}", clips_count_one: "1 clip · {size}",
    search: "Search", all_games: "All games", other_game: "Other", open_folder: "Open clip folder",
    empty_title: "No clips yet",
    empty_hint: "Start a game and press {hk} to save the last {s} seconds.",
    today: "Today, {t}", yesterday: "Yesterday, {t}",
    menu_play: "Play", menu_copy: "Copy (for Discord)", menu_reveal: "Show in folder",
    tip_back: "Back (Esc)", tip_copy: "Copy – paste into Discord with Ctrl+V",
    p_reveal: "Show in folder", p_rename: "Rename", p_delete: "Delete", tip_delete: "Delete (recycle bin)",
    tip_play: "Play / pause (Space)", set_in: "Start", tip_in: "Trim starts here (I)",
    set_out: "End", tip_out: "Trim ends here (O)", tip_reset: "Reset trim",
    sel: "{a} – {b} · {d} s", sel_hint: "Drag the handles to trim",
    export: "Save trim", exporting: "Saving …", exported: "Saved: {f}",
    rename_body: "New name", delete_body: "Move “{f}” to the recycle bin?", delete_ok: "Delete",
    ok: "OK", cancel: "Cancel", close: "Close", error: "Error",
    saved_all: "", unsaved: "Unsaved changes", revert: "Discard", apply: "Apply",
    settings_saved: "Settings saved",
    g_general: "General", g_capture: "Clips", g_video: "Video", g_audio: "Audio",
    s_theme: "Theme", theme_system: "Match Windows", theme_dark: "Dark", theme_light: "Light", theme_oled: "OLED", theme_nord: "Nord",
    s_lang: "Language", lang_auto: "Match Windows",
    s_autogame: "Detect games automatically", h_autogame: "Recording starts with the game and stops when it closes",
    s_start: "Record when the app opens", h_start: "Recording starts together with ClipTool",
    s_sound: "Sound when saving", h_sound: "Short confirmation in game",
    s_autostart: "Start with Windows", h_autostart: "Starts hidden in the notification area",
    s_hotkey: "Hotkey", h_hotkey: "Saves the last seconds", hotkey_press: "Press a key …",
    s_clip_len: "Clip length", s_buffer: "Buffer", h_buffer: "How far back the recording reaches",
    s_folder: "Save to",
    s_monitor: "Monitor", mon_auto: "Automatic – the game's monitor", mon_label: "Monitor {n} · {w}×{h}", mon_primary: " · main",
    preview: "Preview",
    s_fps: "Frame rate", s_format: "Format",
    codec_h264: "H.264 – plays everywhere", codec_hevc: "HEVC – smaller files", codec_av1: "AV1 – smallest",
    s_encoder: "Encoder", enc_auto: "Automatic", enc_cpu: "Processor (slow)",
    s_quality: "Quality", q_vhigh: "Very high", q_high: "High", q_mid: "Medium", q_low: "Low",
    s_bitrate: "Max. bitrate", bitrate_auto: "Automatic", h_bitrate_auto: "Follows frame rate and resolution", h_bitrate: "Upper limit for fast motion",
    s_mouse: "Record mouse cursor",
    s_game: "Game sound", h_game: "Everything you hear", s_out: "Output device", s_vol: "Volume",
    s_mic: "Microphone", s_mic_dev: "Microphone device",
    dev_default: "Windows default", dev_missing: "{d} (not found)",
    s_debug: "Logs", logs: "Open", version: "Version {v}",
    upd_available: "Version <b>{v}</b> is available", upd_now: "Update now",
    upd_loading: "Downloading update … {p} %", upd_installing: "Installing update …",
    g_updates: "Updates", s_upd_check: "Check for updates automatically", h_upd_check: "At start and every 6 hours",
    upd_check_now: "Check now", upd_checking: "Checking …", upd_none: "Latest version", upd_found: "Found version {v}",
    upd_failed: "Update failed: {e}", upd_ready: "Update verified and ready",
    upd_confirm_title: "Update to version {v}", upd_later: "Later", upd_whats_new: "What's new",
    upd_confirm_body: "A new version of ClipTool is available. Install it now? ClipTool restarts afterwards.",
    upd_recording_warn: "The running recording will be stopped for this.",
  },
};

/** Text for `key` in the current language, `{name}` placeholders filled from `vars`. */
function t(key, vars = {}) {
  let s = (STR[state.lang] || STR.de)[key] ?? STR.de[key] ?? key;
  for (const [k, v] of Object.entries(vars)) s = s.replaceAll(`{${k}}`, v);
  return s;
}

function applyStaticTexts() {
  document.documentElement.lang = state.lang;
  $$("[data-i18n]").forEach((el) => (el.textContent = t(el.dataset.i18n)));
  $$("[data-i18n-title]").forEach((el) => (el.title = t(el.dataset.i18nTitle)));
  $$("[data-i18n-ph]").forEach((el) => (el.placeholder = t(el.dataset.i18nPh)));
}

// ------------------------------------------------------------------ themes
const THEMES = {
  dark: { bg: "#111113", panel: "#161618", accent: "#ef5a5f" },
  light: { bg: "#ffffff", panel: "#f3f3f5", accent: "#dc3e44" },
  oled: { bg: "#000000", panel: "#0d0d0e", accent: "#ef5a5f" },
  nord: { bg: "#22262e", panel: "#1e2128", accent: "#88c0d0" },
};
const systemDark = matchMedia("(prefers-color-scheme: dark)");
function applyTheme(name) {
  const resolved = name === "system" ? (systemDark.matches ? "dark" : "light") : (THEMES[name] ? name : "dark");
  document.documentElement.dataset.theme = resolved;
}
systemDark.addEventListener("change", () => state.info && applyTheme(state.info.theme));

// ------------------------------------------------------------------ helpers
const fmtTime = (s) => { s = Math.max(0, Math.floor(s || 0)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`; };
// Non-breaking spaces keep "Alt + F8" on one line.
const fmtHotkey = (hk) => hk.split("+").map((p) => (p.length > 1 ? p[0].toUpperCase() + p.slice(1) : p.toUpperCase())).join(" + ");
const fmtSize = (b) => (b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : b >= 1e6 ? `${Math.round(b / 1e6)} MB` : `${Math.round(b / 1e3)} KB`);
const locale = () => (state.lang === "en" ? "en-GB" : "de-DE");
function niceDate(unix) {
  const d = new Date(unix * 1000), now = new Date();
  const hm = d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  const day = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const diff = (day(now) - day(d)) / 86400000;
  if (diff === 0) return t("today", { t: hm });
  if (diff === 1) return t("yesterday", { t: hm });
  return `${d.toLocaleDateString(locale(), { day: "numeric", month: "short", year: "numeric" })}, ${hm}`;
}
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const gameName = (g) => g || t("other_game");
const clipTitle = (c) => (c.game ? c.title : c.title || t("other_game"));
/** Same formula as display::auto_bitrate in Rust. */
function autoBitrate(fps, w, h) {
  const px = (Math.max(1, w) * Math.max(1, h)) / (1920 * 1080);
  const mbit = 40 * Math.pow(Math.max(1, fps) / 60, 0.8) * Math.pow(px, 0.75);
  return Math.min(200, Math.max(10, Math.round(mbit / 5) * 5));
}

let toastTimer;
function toast(text) {
  const el = $("#toast");
  el.textContent = text;
  el.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.add("hidden"), 2600);
}

function modal({ title, body = "", input = null, ok = t("ok"), cancel = t("cancel") }) {
  return new Promise((resolve) => {
    $("#modal-title").textContent = title;
    const b = $("#modal-body");
    b.innerHTML = "";
    if (typeof body === "string") b.textContent = body; else b.append(body);
    let field = null;
    if (input !== null) {
      field = document.createElement("input");
      field.value = input;
      b.append(field);
    }
    const okBtn = $("#modal-ok"), cancelBtn = $("#modal-cancel");
    okBtn.textContent = ok;
    cancelBtn.textContent = cancel || "";
    cancelBtn.classList.toggle("hidden", cancel === null);
    $("#modal").classList.remove("hidden");
    (field || okBtn).focus();
    if (field) field.select();
    const done = (v) => {
      $("#modal").classList.add("hidden");
      okBtn.onclick = cancelBtn.onclick = null;
      document.removeEventListener("keydown", key, true);
      resolve(v);
    };
    const key = (e) => {
      if (e.key === "Escape") { e.stopPropagation(); done(null); }
      if (e.key === "Enter") { e.stopPropagation(); done(field ? field.value : true); }
    };
    document.addEventListener("keydown", key, true);
    okBtn.onclick = () => done(field ? field.value : true);
    cancelBtn.onclick = () => done(null);
  });
}

async function run(cmd, args) {
  try { return await invoke(cmd, args); }
  catch (e) { await modal({ title: t("error"), body: String(e), cancel: null }); throw e; }
}

// -------------------------------------------------------------- navigation
function go(view) {
  if (view !== "player") releaseVideo();
  state.view = view;
  $$(".view").forEach((v) => v.classList.toggle("active", v.id === `view-${view}`));
  $$(".nav").forEach((n) => n.classList.toggle("active", n.dataset.view === (view === "player" ? "clips" : view)));
  if (view === "clips") loadClips();
}
$$(".nav").forEach((n) => (n.onclick = () => go(n.dataset.view)));

// ---------------------------------------------------------------- sidebar
function renderStatus() {
  const i = state.info;
  if (!i) return;
  const titles = { running: t("st_running"), starting: t("st_starting"), error: t("st_error") };
  $("#dot").className = `dot ${i.state}`;
  $("#status-title").textContent = titles[i.state] || t("st_off");
  const detail = $("#status-detail");
  detail.classList.toggle("error", i.state === "error");
  if (i.state === "running") {
    detail.innerHTML = i.game ? `<b>${esc(i.game)}</b> · ${esc(i.message)}` : esc(i.message);
  } else if (i.state === "stopped") {
    detail.textContent = state.cfg && state.cfg.auto_game ? t("st_hint_auto") : t("st_hint_off", { hk: fmtHotkey(i.hotkey) });
  } else detail.textContent = i.message;

  const running = i.state === "running", active = running || i.state === "starting";
  const main = $("#main-btn");
  main.textContent = running ? (state.saving ? t("btn_saving") : t("btn_save")) : t("btn_start");
  main.disabled = i.state === "starting" || state.saving;
  $("#stop-btn").classList.toggle("hidden", !active);
  $("#buffer").classList.toggle("hidden", !running);
  $("#buffer-fill").style.width = `${(100 * i.buffered) / Math.max(1, i.buffer_total)}%`;
  $("#hotkey-chip").textContent = `${fmtHotkey(i.hotkey)}`;
  $("#hotkey-chip").title = t("chip_secs", { s: i.clip_seconds });
  $("#empty-hint").textContent = t("empty_hint", { hk: fmtHotkey(i.hotkey), s: i.clip_seconds });
  renderUpdate();
}

/** Sidebar box for a newer release: "Update now", then download progress. */
function renderUpdate() {
  const i = state.info, box = $("#update-box");
  box.classList.toggle("hidden", !(i && i.update));
  if (!i || !i.update) return;
  const busy = i.updating || state.updatePct != null;
  const pct = state.updatePct ?? 0;
  $("#update-text").innerHTML = busy
    ? esc(pct >= 100 ? t("upd_installing") : t("upd_loading", { p: pct }))
    : t("upd_available", { v: esc(i.update.version) });
  $("#update-bar").classList.toggle("hidden", !busy);
  $("#update-fill").style.width = `${pct}%`;
  const btn = $("#update-btn");
  btn.classList.toggle("hidden", busy);
  btn.textContent = t("upd_now");
  btn.title = i.update.page;
}
$("#update-btn").onclick = () => confirmUpdate();

/** "What's new" lines ("- ...") from the release notes. */
function releaseLines(notes) {
  const out = [];
  for (const line of (notes || "").split(/\r?\n/)) {
    if (/^\s*[-*]\s+/.test(line)) out.push(line.replace(/^\s*[-*]\s+/, "").replace(/\*\*/g, ""));
    else if (out.length && /^\s*(#|\*\*)/.test(line)) break; // end of the first list
  }
  return out.slice(0, 8);
}

/** Ask before installing. Nothing is installed without this OK. */
async function confirmUpdate() {
  const u = state.info && state.info.update;
  if (!u || state.info.updating || state.updatePct != null) return;
  const body = document.createElement("div");
  const intro = document.createElement("p");
  intro.textContent = t("upd_confirm_body");
  body.append(intro);
  const lines = releaseLines(u.notes);
  if (lines.length) {
    const head = document.createElement("div");
    head.className = "upd-new";
    head.textContent = t("upd_whats_new");
    const ul = document.createElement("ul");
    for (const l of lines) { const li = document.createElement("li"); li.textContent = l; ul.append(li); }
    body.append(head, ul);
  }
  if (state.info.running) {
    const warn = document.createElement("p");
    warn.className = "upd-warn";
    warn.textContent = t("upd_recording_warn");
    body.append(warn);
  }
  const ok = await modal({ title: t("upd_confirm_title", { v: u.version }), body, ok: t("upd_now"), cancel: t("upd_later") });
  if (!ok) return;
  state.updatePct = 0;
  renderUpdate();
  invoke("install_update");
}

/** Open the dialog once per new version, as soon as the window shows it. */
function maybePromptUpdate() {
  const u = state.info && state.info.update;
  if (!u || state.promptedFor === u.version || document.hidden) return;
  if (!$("#modal").classList.contains("hidden")) return; // another dialog is open; try again later
  state.promptedFor = u.version;
  confirmUpdate();
}

async function refreshInfo() {
  state.info = await invoke("get_info");
  // While a theme is only previewed in the settings, keep showing the preview.
  applyTheme(state.previewTheme || state.info.theme);
  if (state.info.lang !== state.lang) {
    state.lang = state.info.lang;
    applyStaticTexts();
  }
  renderStatus();
  maybePromptUpdate();
}
setInterval(refreshInfo, 1000);

$("#main-btn").onclick = () => {
  if (state.info && state.info.state === "running") invoke("save_clip");
  else invoke("toggle_recording").then(refreshInfo);
};
$("#stop-btn").onclick = () => invoke("toggle_recording").then(refreshInfo);

T.event.listen("status", refreshInfo);
T.event.listen("game", refreshInfo);
T.event.listen("toast", (e) => toast(e.payload));
T.event.listen("saving", () => { state.saving = true; renderStatus(); });
T.event.listen("update", refreshInfo);
T.event.listen("update-progress", (e) => { state.updatePct = e.payload; renderUpdate(); });
T.event.listen("update-failed", (e) => { state.updatePct = null; renderUpdate(); toast(t("upd_failed", { e: e.payload })); });
T.event.listen("update-done", () => { state.updatePct = null; renderUpdate(); toast(t("upd_ready")); });
T.event.listen("clip-saved", (e) => {
  state.saving = false;
  renderStatus();
  if (e.payload.path) {
    state.selected = e.payload.path;
    if (state.view === "clips") loadClips();
  }
});

// ------------------------------------------------------------------ clips
const metaQueue = [];
let metaBusy = 0;
function queueMeta(clip) {
  metaQueue.push(clip);
  pumpMeta();
}
function pumpMeta() {
  while (metaBusy < 3 && metaQueue.length) {
    const clip = metaQueue.shift();
    metaBusy++;
    invoke("clip_meta", { path: clip.path })
      .then((m) => {
        clip.thumb = m.thumb;
        clip.duration = m.duration;
        const card = document.querySelector(`.clip[data-path="${CSS.escape(clip.path)}"]`);
        if (card) card.replaceWith(clipCard(clip));
      })
      .catch(() => {})
      .finally(() => { metaBusy--; pumpMeta(); });
  }
}

function clipCard(c) {
  const el = document.createElement("div");
  el.className = "clip" + (state.selected === c.path ? " selected" : "");
  el.dataset.path = c.path;
  el.title = c.file;
  el.innerHTML = `
    <div class="thumb" ${c.thumb ? `style="background-image:url('${fileUrl(c.thumb)}')"` : ""}>
      ${c.duration ? `<span class="dur">${fmtTime(c.duration)}</span>` : ""}
    </div>
    <div class="title">${esc(clipTitle(c))}</div>
    <div class="sub">${niceDate(c.date)} · ${fmtSize(c.size)}</div>`;
  el.onclick = () => openClip(c.path);
  el.oncontextmenu = (e) => { e.preventDefault(); select(c.path); clipMenu(e.clientX, e.clientY, c.path); };
  return el;
}

function select(path) {
  state.selected = path;
  $$(".clip").forEach((x) => x.classList.toggle("selected", x.dataset.path === path));
}

async function loadClips() {
  state.clips = await invoke("list_clips");
  const games = {};
  state.clips.forEach((c) => (games[c.game] = (games[c.game] || 0) + 1));
  const gf = $("#game-filter"), chosen = gf.value;
  // "*" = all games; "" is the "other" group (clips not named Game_date_time).
  gf.innerHTML = `<option value="*">${esc(t("all_games"))}</option>` +
    Object.keys(games).sort((a, b) => gameName(a).localeCompare(gameName(b)))
      .map((g) => `<option value="${esc(g)}">${esc(gameName(g))} (${games[g]})</option>`).join("");
  gf.value = chosen in games ? chosen : "*";
  const total = state.clips.reduce((s, c) => s + c.size, 0), n = state.clips.length;
  $("#clips-count").textContent = n ? t(n === 1 ? "clips_count_one" : "clips_count", { n, size: fmtSize(total) }) : "";
  $("#clips-count").title = state.info ? state.info.output_dir : "";
  renderGrid();
  state.clips.filter((c) => !c.thumb || !c.duration).forEach(queueMeta);
}

function renderGrid() {
  const q = $("#search").value.trim().toLowerCase(), game = $("#game-filter").value;
  const shown = state.clips.filter((c) => (!q || `${clipTitle(c)} ${c.file}`.toLowerCase().includes(q)) && (game === "*" || c.game === game));
  const grid = $("#grid");
  grid.replaceChildren(...shown.map(clipCard));
  $("#empty").classList.toggle("hidden", state.clips.length > 0);
  grid.classList.toggle("hidden", state.clips.length === 0);
  $(".page-head .search").classList.toggle("hidden", state.clips.length === 0);
  $("#game-filter").classList.toggle("hidden", state.clips.length === 0);
}
$("#search").oninput = renderGrid;
$("#game-filter").onchange = renderGrid;
$("#open-folder").onclick = () => invoke("clip_action", { action: "folder", path: "" });

function clipMenu(x, y, path) {
  const m = $("#menu");
  m.innerHTML = `
    <button data-a="open"><i>&#xE768;</i>${esc(t("menu_play"))}</button>
    <button data-a="copy"><i>&#xE8C8;</i>${esc(t("menu_copy"))}</button>
    <button data-a="reveal"><i>&#xE838;</i>${esc(t("menu_reveal"))}</button>
    <button data-a="rename"><i>&#xE8AC;</i>${esc(t("p_rename"))}</button><hr>
    <button data-a="delete" class="danger"><i>&#xE74D;</i>${esc(t("p_delete"))}</button>`;
  m.classList.remove("hidden");
  m.style.left = `${Math.min(x, innerWidth - m.offsetWidth - 8)}px`;
  m.style.top = `${Math.min(y, innerHeight - m.offsetHeight - 8)}px`;
  m.onclick = (e) => {
    const a = e.target.closest("button")?.dataset.a;
    m.classList.add("hidden");
    if (a === "open") openClip(path); else if (a) clipAction(a, path);
  };
}
document.addEventListener("click", (e) => { if (!e.target.closest("#menu")) $("#menu").classList.add("hidden"); });
document.addEventListener("contextmenu", (e) => { if (!e.target.closest(".clip")) e.preventDefault(); });

async function clipAction(act, path) {
  const name = path.split("\\").pop();
  if (act === "rename") {
    const stem = name.replace(/\.mp4$/i, "");
    const v = await modal({ title: t("p_rename"), body: t("rename_body"), input: stem, ok: t("p_rename") });
    if (!v || v === stem) return;
    const inPlayer = state.view === "player";
    if (inPlayer) releaseVideo();
    try {
      const np = await run("rename_clip", { path, name: v });
      if (inPlayer) openClip(np); else { state.selected = np; loadClips(); }
    } catch { if (inPlayer) openClip(path); }
    return;
  }
  if (act === "delete") {
    const ok = await modal({ title: t("p_delete"), body: t("delete_body", { f: name }), ok: t("delete_ok") });
    if (!ok) return;
    const inPlayer = state.view === "player";
    if (inPlayer) releaseVideo();
    try { await run("clip_action", { action: "delete", path }); } catch { return; }
    if (inPlayer) go("clips"); else loadClips();
    return;
  }
  await run("clip_action", { action: act, path });
}

// ----------------------------------------------------------------- player
const video = $("#video");
const tl = { a: 0, b: 0, dur: 0, drag: null };
const MIN_RANGE = 0.5;

function openClip(path) {
  state.current = path;
  state.selected = path;
  go("player");
  $("#player-title").textContent = path.split("\\").pop().replace(/\.mp4$/i, "");
  video.src = fileUrl(path);
  video.volume = $("#volume").value / 100;
  paintRange($("#volume"));
  video.play().catch(() => {});
}
function releaseVideo() {
  video.pause();
  video.removeAttribute("src");
  video.load();
}
video.onloadedmetadata = () => { tl.dur = video.duration; tl.a = 0; tl.b = tl.dur; drawTimeline(); };
video.ontimeupdate = () => {
  if (trimmed() && !video.paused && video.currentTime >= tl.b) video.currentTime = tl.a; // loop inside the selection
  drawTimeline();
};
video.onplay = video.onpause = () => ($("#play i").innerHTML = video.paused ? "&#xE768;" : "&#xE769;");
video.onclick = togglePlay;

const trimmed = () => tl.dur > 0 && (tl.a > 0.01 || tl.b < tl.dur - 0.01);
function togglePlay() {
  if (video.paused) {
    if (trimmed() && !(video.currentTime >= tl.a && video.currentTime < tl.b - 0.05)) video.currentTime = tl.a;
    video.play();
  } else video.pause();
}
function step(sec) { video.currentTime = Math.max(0, Math.min(tl.dur, video.currentTime + sec)); }
function setRange(a, b) {
  a = Math.max(0, Math.min(a, tl.dur));
  b = Math.max(0, Math.min(b, tl.dur));
  if (b - a < MIN_RANGE) return;
  tl.a = a; tl.b = b;
  drawTimeline();
}
function drawTimeline() {
  const el = $("#timeline"), w = el.clientWidth, x = (s) => (tl.dur ? (w * s) / tl.dur : 0);
  const pos = video.currentTime || 0, isTrim = trimmed();
  el.classList.toggle("trimmed", isTrim);
  Object.assign($("#sel").style, { left: `${x(tl.a)}px`, width: `${x(tl.b) - x(tl.a)}px` });
  const pp = Math.min(Math.max(pos, tl.a), tl.b);
  Object.assign($("#played").style, { left: `${x(tl.a)}px`, width: `${x(pp) - x(tl.a)}px` });
  $("#handle-a").style.left = `${x(tl.a)}px`;
  $("#handle-b").style.left = `${x(tl.b)}px`;
  $("#playhead").style.left = `${x(pos)}px`;
  $("#time").textContent = `${fmtTime(pos)} / ${fmtTime(tl.dur)}`;
  $("#export").disabled = !isTrim || $("#export").dataset.busy === "1";
  $("#reset").classList.toggle("hidden", !isTrim);
  $("#sel-label").textContent = isTrim
    ? t("sel", { a: fmtTime(tl.a), b: fmtTime(tl.b), d: (tl.b - tl.a).toFixed(1) })
    : t("sel_hint");
}
addEventListener("resize", drawTimeline);

const tlEl = $("#timeline");
const timeAt = (e) => { const r = tlEl.getBoundingClientRect(); return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) * tl.dur; };
tlEl.onpointerdown = (e) => {
  if (!tl.dur) return;
  tl.drag = e.target.id === "handle-a" ? "a" : e.target.id === "handle-b" ? "b" : "pos";
  tlEl.setPointerCapture(e.pointerId);
  if (tl.drag === "pos") video.currentTime = timeAt(e);
};
tlEl.onpointermove = (e) => {
  if (!tl.drag) return;
  const s = timeAt(e);
  if (tl.drag === "a") { setRange(Math.min(s, tl.b - MIN_RANGE), tl.b); video.currentTime = tl.a; }
  else if (tl.drag === "b") { setRange(tl.a, Math.max(s, tl.a + MIN_RANGE)); video.currentTime = tl.b; }
  else video.currentTime = s;
};
tlEl.onpointerup = () => (tl.drag = null);

$("#play").onclick = togglePlay;
$("#set-in").onclick = () => setRange(video.currentTime, tl.b);
$("#set-out").onclick = () => setRange(tl.a, video.currentTime);
$("#reset").onclick = () => setRange(0, tl.dur);
$("#back").onclick = () => go("clips");
$("#volume").oninput = (e) => { video.volume = e.target.value / 100; paintRange(e.target); };
$$(".player-head [data-act]").forEach((b) => (b.onclick = () => state.current && clipAction(b.dataset.act, state.current)));

$("#export").onclick = async () => {
  if (!trimmed() || !state.current) return;
  const btn = $("#export"), label = $("#export span");
  btn.dataset.busy = "1";
  btn.disabled = true;
  label.textContent = t("exporting");
  try {
    const np = await run("trim_clip", { path: state.current, start: tl.a, end: tl.b });
    toast(t("exported", { f: np.split("\\").pop() }));
    openClip(np);
  } catch {}
  btn.dataset.busy = "0";
  label.textContent = t("export");
  drawTimeline();
};

document.addEventListener("keydown", (e) => {
  if (state.view !== "player" || e.target.tagName === "INPUT" || !$("#modal").classList.contains("hidden")) return;
  const k = e.key.toLowerCase();
  const actions = { " ": togglePlay, arrowleft: () => step(-5), arrowright: () => step(5), ",": () => step(-1 / 30),
    ".": () => step(1 / 30), i: () => setRange(video.currentTime, tl.b), o: () => setRange(tl.a, video.currentTime),
    escape: () => go("clips") };
  if (actions[k]) { e.preventDefault(); actions[k](); }
});

// --------------------------------------------------------------- settings
const paintRange = (el) => el.style.setProperty("--p", `${((el.value - el.min) / (el.max - el.min)) * 100}%`);
let autostartSaved = false;
let hotkeyValue = "";
let themeValue = "dark";
let devices = [[], []];
let monitors = [];

function row(label, hint, ctl, id = "") {
  return `<div class="srow"${id ? ` id="${id}"` : ""}><div class="label">${esc(label)}${hint ? `<div class="hint"${id ? ` id="${id}-hint"` : ""}>${esc(hint)}</div>` : ""}</div><div class="ctl">${ctl}</div></div>`;
}
const sw = (id) => `<label class="switch"><input type="checkbox" id="${id}"><span></span></label>`;
const sel = (id, opts, cls = "") => `<select id="${id}" class="${cls}">${opts.map(([v, l]) => `<option value="${esc(v)}">${esc(l)}</option>`).join("")}</select>`;
const group = (title, rows) => `<section class="sgroup"><div class="group-title">${esc(title)}</div><div class="group">${rows.join("")}</div></section>`;

async function loadSettings() {
  const [cfg, devs, autostart, mons] = await Promise.all([
    invoke("get_config"), invoke("list_devices"), invoke("get_autostart"), invoke("list_monitors")]);
  state.cfg = cfg;
  devices = devs;
  monitors = mons;
  autostartSaved = autostart;
  buildSettings();
  fillSettings();
}

function themePicker() {
  const opts = [["system", t("theme_system")], ["dark", t("theme_dark")], ["light", t("theme_light")], ["oled", t("theme_oled")], ["nord", t("theme_nord")]];
  return `<div class="themes">${opts.map(([v, l]) => {
    const th = v === "system" ? null : THEMES[v];
    const style = th ? `background:${th.bg};--sw-panel:${th.panel};--sw-accent:${th.accent}`
      : `background:linear-gradient(135deg,#111113 50%,#ffffff 50%);--sw-panel:transparent;--sw-accent:#ef5a5f`;
    return `<button class="theme-opt" data-theme-value="${v}"><span class="swatch" style="${style}"></span>${esc(l)}</button>`;
  }).join("")}</div>`;
}

/** (Re)build the settings form in the current language. */
function buildSettings() {
  const cfg = state.cfg, [outs, ins] = devices;
  const dev = (list, cur) => [["", t("dev_default")], ...list.map((d) => [d, d]),
    ...(cur && !list.includes(cur) ? [[cur, t("dev_missing", { d: cur })]] : [])];
  const secs = [15, 20, 30, 45, 60, 90, 120, 180, 300];
  if (!secs.includes(cfg.clip_seconds)) secs.push(cfg.clip_seconds);
  const monOpts = [["auto", t("mon_auto")], ...monitors.map((m) =>
    [String(m.index), t("mon_label", { n: m.index + 1, w: m.width, h: m.height }) + (m.primary ? t("mon_primary") : "")])];
  if (!monitors.some((m) => m.index === cfg.monitor)) monOpts.push([String(cfg.monitor), `Monitor ${cfg.monitor + 1}`]);

  $("#settings-groups").innerHTML =
    group(t("g_general"), [
      row(t("s_theme"), "", themePicker()),
      row(t("s_lang"), "", sel("language", [["auto", t("lang_auto")], ["de", "Deutsch"], ["en", "English"]], "narrow")),
      row(t("s_autogame"), t("h_autogame"), sw("auto_game")),
      row(t("s_start"), t("h_start"), sw("start_buffer_on_launch")),
      row(t("s_sound"), t("h_sound"), sw("sound_feedback")),
      row(t("s_autostart"), t("h_autostart"), sw("autostart")),
    ]) +
    group(t("g_capture"), [
      row(t("s_hotkey"), t("h_hotkey"), `<button id="hotkey" class="hotkey-btn"></button>`),
      row(t("s_clip_len"), "", sel("clip_seconds", secs.sort((a, b) => a - b).map((s) => [s, `${s} s`]), "narrow")),
      row(t("s_buffer"), t("h_buffer"), `<input id="buffer_seconds" type="number" min="30" max="1800" step="30" class="narrow"><span class="unit">s</span>`),
      row(t("s_folder"), "", `<input id="output_dir" class="path">`),
    ]) +
    group(t("g_video"), [
      row(t("s_monitor"), "", `${sel("monitor", monOpts)}<button id="preview" class="ghost">${esc(t("preview"))}</button>`),
      row(t("s_fps"), "", sel("fps", [30, 60, 120, 144, 165, 240].map((f) => [f, `${f} FPS`]), "narrow")),
      row(t("s_format"), "", sel("codec", [["h264", t("codec_h264")], ["hevc", t("codec_hevc")], ["av1", t("codec_av1")]])),
      row(t("s_encoder"), "", sel("encoder", [["auto", t("enc_auto")], ["nvenc", "NVIDIA NVENC"], ["amf", "AMD AMF"], ["qsv", "Intel Quick Sync"], ["cpu", t("enc_cpu")]])),
      row(t("s_quality"), "", `<span class="muted" id="quality-label"></span><input type="range" id="quality" min="14" max="34" style="direction: rtl">`),
      row(t("s_bitrate"), t("h_bitrate_auto"), `<label class="muted" style="display:flex;gap:8px;align-items:center">${esc(t("bitrate_auto"))}${sw("bitrate_auto")}</label><input id="max_bitrate_mbps" type="number" min="5" max="200" step="5" class="narrow"><span class="unit">Mbit/s</span>`, "bitrate-row"),
      row(t("s_mouse"), "", sw("draw_mouse")),
    ]) +
    group(t("g_audio"), [
      row(t("s_game"), t("h_game"), sw("game_audio")),
      row(t("s_out"), "", sel("game_audio_device", dev(outs, cfg.game_audio_device))),
      row(t("s_vol"), "", `<span class="muted" id="game_volume-label"></span><input type="range" id="game_volume" min="0" max="200">`),
      row(t("s_mic"), "", sw("mic")),
      row(t("s_mic_dev"), "", sel("mic_device", dev(ins, cfg.mic_device))),
      row(t("s_vol"), "", `<span class="muted" id="mic_volume-label"></span><input type="range" id="mic_volume" min="0" max="200">`),
    ]) +
    group(t("g_updates"), [
      row(t("version", { v: state.info ? state.info.version : "" }), "",
        `<span class="muted" id="upd-result"></span><button id="upd-check" class="ghost">${esc(t("upd_check_now"))}</button>`),
      row(t("s_upd_check"), t("h_upd_check"), sw("update_check")),
    ]) +
    group(t("s_debug"), [
      row("cliptool.log", "", `<button id="logs" class="ghost">${esc(t("logs"))}</button>`),
    ]);
  $("#upd-check").onclick = checkUpdateNow;

  $("#preview").onclick = previewMonitor;
  $("#logs").onclick = () => invoke("clip_action", { action: "logs", path: "" });
  $("#hotkey").onclick = captureHotkey;
  $$(".theme-opt").forEach((b) => (b.onclick = () => {
    themeValue = b.dataset.themeValue;
    state.previewTheme = themeValue; // live preview; "Discard" switches back
    applyTheme(themeValue);
    markTheme();
    setDirty(true);
  }));
}
$("#settings-groups").addEventListener("input", () => { updateLabels(); setDirty(true); });
$("#settings-groups").addEventListener("change", () => { updateLabels(); setDirty(true); });

function markTheme() {
  $$(".theme-opt").forEach((b) => b.classList.toggle("active", b.dataset.themeValue === themeValue));
}

function fillSettings() {
  const c = state.cfg;
  for (const k of ["language", "clip_seconds", "buffer_seconds", "output_dir", "fps", "codec", "encoder", "quality", "max_bitrate_mbps", "game_audio_device", "mic_device"]) $(`#${k}`).value = c[k];
  for (const k of ["draw_mouse", "game_audio", "mic", "start_buffer_on_launch", "sound_feedback", "auto_game", "bitrate_auto", "update_check"]) $(`#${k}`).checked = c[k];
  $("#monitor").value = c.monitor_auto ? "auto" : String(c.monitor);
  $("#autostart").checked = autostartSaved;
  $("#game_volume").value = Math.round(c.game_volume * 100);
  $("#mic_volume").value = Math.round(c.mic_volume * 100);
  hotkeyValue = c.hotkey;
  themeValue = c.theme;
  state.previewTheme = null;
  applyTheme(themeValue);
  markTheme();
  $("#hotkey").textContent = fmtHotkey(hotkeyValue);
  updateLabels();
  setDirty(false);
}

/** Size of the monitor the bitrate is computed for (auto = main monitor until a game runs). */
function bitrateMonitor() {
  const v = $("#monitor").value;
  const m = v === "auto" ? monitors.find((x) => x.primary) : monitors.find((x) => String(x.index) === v);
  return m || { width: 1920, height: 1080 };
}

function updateLabels() {
  const q = +$("#quality").value;
  $("#quality-label").textContent = t(q <= 18 ? "q_vhigh" : q <= 22 ? "q_high" : q <= 26 ? "q_mid" : "q_low");
  $("#game_volume-label").textContent = `${$("#game_volume").value} %`;
  $("#mic_volume-label").textContent = `${$("#mic_volume").value} %`;
  $$("#settings-groups input[type=range]").forEach(paintRange);
  $("#game_audio_device").disabled = $("#game_volume").disabled = !$("#game_audio").checked;
  $("#mic_device").disabled = $("#mic_volume").disabled = !$("#mic").checked;
  // Automatic bitrate: show the value it will use, updated live when the frame rate changes.
  const auto = $("#bitrate_auto").checked, br = $("#max_bitrate_mbps");
  br.disabled = auto;
  if (auto) { const m = bitrateMonitor(); br.value = autoBitrate(+$("#fps").value, m.width, m.height); }
  $("#bitrate-row-hint").textContent = auto ? t("h_bitrate_auto") : t("h_bitrate");
}

function setDirty(d) {
  $("#apply").disabled = !d;
  $("#revert").classList.toggle("hidden", !d);
  $("#dirty").textContent = d ? t("unsaved") : t("saved_all");
}

function collect() {
  const n = (id) => parseInt($(`#${id}`).value, 10) || 0;
  const mon = $("#monitor").value;
  return {
    ...state.cfg,
    language: $("#language").value,
    theme: themeValue,
    auto_game: $("#auto_game").checked,
    hotkey: hotkeyValue,
    clip_seconds: n("clip_seconds"),
    buffer_seconds: Math.max(30, n("buffer_seconds")),
    output_dir: $("#output_dir").value.trim() || state.cfg.output_dir,
    monitor_auto: mon === "auto",
    monitor: mon === "auto" ? state.cfg.monitor : parseInt(mon, 10) || 0,
    fps: n("fps"),
    codec: $("#codec").value,
    encoder: $("#encoder").value,
    quality: n("quality"),
    bitrate_auto: $("#bitrate_auto").checked,
    max_bitrate_mbps: Math.max(5, n("max_bitrate_mbps")),
    draw_mouse: $("#draw_mouse").checked,
    game_audio: $("#game_audio").checked,
    game_audio_device: $("#game_audio_device").value,
    game_volume: n("game_volume") / 100,
    mic: $("#mic").checked,
    mic_device: $("#mic_device").value,
    mic_volume: n("mic_volume") / 100,
    start_buffer_on_launch: $("#start_buffer_on_launch").checked,
    sound_feedback: $("#sound_feedback").checked,
    update_check: $("#update_check").checked,
  };
}

async function checkUpdateNow() {
  const btn = $("#upd-check"), out = $("#upd-result");
  btn.disabled = true;
  out.textContent = t("upd_checking");
  try {
    const v = await invoke("check_update");
    out.textContent = v ? t("upd_found", { v }) : t("upd_none");
    await refreshInfo();
    if (v) confirmUpdate();
  } catch (e) {
    out.textContent = t("upd_failed", { e });
  }
  btn.disabled = false;
}

$("#apply").onclick = async () => {
  const cfg = collect(), autostart = $("#autostart").checked;
  try { await run("apply_settings", { cfg, autostart }); } catch { return; }
  state.cfg = await invoke("get_config");
  autostartSaved = autostart;
  await refreshInfo();           // picks up language and theme
  const scroll = $(".settings-scroll").scrollTop;
  buildSettings();
  fillSettings();
  $(".settings-scroll").scrollTop = scroll;
  loadClips();                   // dates and "other" group in the new language
  toast(t("settings_saved"));
};
$("#revert").onclick = fillSettings;

async function captureHotkey() {
  const btn = $("#hotkey");
  btn.classList.add("capturing");
  btn.textContent = t("hotkey_press");
  await invoke("hotkey_capture", { active: true });
  const named = { " ": "space", pageup: "pageup", pagedown: "pagedown", home: "home", end: "end", insert: "insert",
    delete: "delete", printscreen: "print", pause: "pause", scrolllock: "scrolllock", arrowleft: "left",
    arrowright: "right", arrowup: "up", arrowdown: "down" };
  const onKey = async (e) => {
    e.preventDefault();
    e.stopPropagation();
    const k = e.key.toLowerCase();
    if (["shift", "control", "alt", "meta", "altgraph"].includes(k)) return;
    let name = null;
    if (k === "escape") name = "";
    else if (/^f([1-9]|1\d|2[0-4])$/.test(k)) name = k;
    else if (/^Key[A-Z]$/.test(e.code)) name = e.code.slice(3).toLowerCase();
    else if (/^Digit\d$/.test(e.code)) name = e.code.slice(5);
    else if (/^Numpad\d$/.test(e.code)) name = "num" + e.code.slice(6);
    else if (named[k]) name = named[k];
    if (name === null) return;
    document.removeEventListener("keydown", onKey, true);
    if (name) {
      const mods = [e.ctrlKey && "ctrl", e.altKey && "alt", e.shiftKey && "shift", e.metaKey && "win"].filter(Boolean);
      const combo = [...mods, name].join("+");
      if (combo !== hotkeyValue) { hotkeyValue = combo; setDirty(true); }
    }
    btn.classList.remove("capturing");
    btn.textContent = fmtHotkey(hotkeyValue);
    await invoke("hotkey_capture", { active: false });
  };
  document.addEventListener("keydown", onKey, true);
}

async function previewMonitor() {
  const v = $("#monitor").value;
  const m = v === "auto" ? (monitors.find((x) => x.primary) || { index: 0 }).index : parseInt(v, 10) || 0;
  const btn = $("#preview");
  btn.disabled = true;
  try {
    const png = await run("preview_monitor", { monitor: m });
    const img = document.createElement("img");
    img.src = `${fileUrl(png)}?t=${Date.now()}`;
    await modal({ title: `Monitor ${m + 1}`, body: img, cancel: null, ok: t("close") });
  } catch {}
  btn.disabled = false;
}

// ------------------------------------------------------------------- init
(async () => {
  await refreshInfo();
  applyStaticTexts();
  await loadSettings();
  renderStatus();
  loadClips();
})();
