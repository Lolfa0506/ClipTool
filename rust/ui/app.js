// ClipTool UI. Talks to the Rust side through Tauri commands and events.
const T = window.__TAURI__;
const invoke = T.core.invoke;
const fileUrl = (p) => T.core.convertFileSrc(p);
const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];

const state = { info: null, cfg: null, clips: [], view: "clips", current: null, selected: null, saving: false, lang: "de",
  checked: new Set(), favOnly: false, sort: "new" };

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


// Texts added in 2.3.
Object.assign(STR.de, {
  screenshot: "Screenshot", view: "Ansehen", favorite: "Favorit", only_favs: "Nur Favoriten",
  fav_add: "Zu Favoriten", fav_remove: "Aus Favoriten entfernen",
  edit_tags: "Tags bearbeiten", tags_hint: "Mit Komma trennen, z. B. Ace, Ranked",
  sort_new: "Neueste zuerst", sort_old: "Älteste zuerst", sort_size: "Größte zuerst", sort_length: "Längste zuerst", sort_game: "Nach Spiel",
  selected: "{n} ausgewählt", make_montage: "Montage erstellen", montage_busy: "Montage wird erstellt …", montage_done: "Montage gespeichert",
  delete_many: "{n} Dateien in den Papierkorb verschieben?",
  export_menu: "Exportieren", exp_discord: "Für Discord (unter 10 MB)", exp_vertical: "Hochformat 9:16 (TikTok, Shorts)",
  exp_gif: "GIF (max. 15 s)", exp_send: "An Discord senden", exporting: "Exportiere …", discord_ready: "Kopiert – in Discord mit Strg+V einfügen",
  sending: "Sende an Discord …", sent: "An Discord gesendet", crop_hint: "Ausschnitt mit der Maus verschieben", crop_save: "Hochformat speichern",
  g_auto: "Automatische Clips", s_autoclips: "Kills automatisch clippen", h_autoclips: "Nur die angehakten Momente werden gespeichert",
  h_auto_valo: "Liest den Killfeed am Bildschirm – Streamer-Modus im Spiel ausschalten",
  s_riot_name: "Dein Riot-Name", h_riot_name: "Für VALORANT: so wie er im Killfeed steht, ohne #Tag", riot_name_ph: "Name",
  cs2_ok: "CS2 eingerichtet – aktiv ab dem nächsten CS2-Start", cs2_missing: "CS2 nicht gefunden", cs2_error: "CS2: {e}",
  g_share: "Teilen", s_webhook: "Discord-Webhook", h_webhook: "Server-Einstellungen → Integrationen → Webhooks → URL kopieren",
  g_storage: "Speicher", s_cleanup_days: "Alte Clips löschen", s_cleanup_gb: "Ordner höchstens", h_cleanup: "Favoriten werden nie gelöscht, alles landet im Papierkorb",
  never: "Nie", after_days: "nach {n} Tagen", unlimited: "Unbegrenzt", cleanup_now: "Jetzt aufräumen", cleanup_done: "{n} Dateien entfernt ({size})",
  s_hotkey_long: "Langer Clip", h_hotkey_long: "Zweiter Hotkey für längere Clips", s_long_len: "Länge langer Clip",
  s_hotkey_shot: "Screenshot", h_hotkey_shot: "Bild vom Spiel in Clips\\Screenshots",
  s_window: "Nur das Spielfenster aufnehmen", h_window: "Benachrichtigungen und andere Fenster bleiben draußen",
  s_tracks: "Getrennte Tonspuren", h_tracks: "Spiel und Mikrofon zusätzlich einzeln, zum Nachbearbeiten",
  s_overlay: "Hinweis im Spiel", h_overlay: "Kleine Meldung oben rechts, wenn ein Clip gespeichert wurde",
});
Object.assign(STR.en, {
  screenshot: "Screenshot", view: "View", favorite: "Favorite", only_favs: "Favorites only",
  fav_add: "Add to favorites", fav_remove: "Remove from favorites",
  edit_tags: "Edit tags", tags_hint: "Separate with commas, e.g. Ace, Ranked",
  sort_new: "Newest first", sort_old: "Oldest first", sort_size: "Largest first", sort_length: "Longest first", sort_game: "By game",
  selected: "{n} selected", make_montage: "Create montage", montage_busy: "Creating montage …", montage_done: "Montage saved",
  delete_many: "Move {n} files to the recycle bin?",
  export_menu: "Export", exp_discord: "For Discord (below 10 MB)", exp_vertical: "Vertical 9:16 (TikTok, Shorts)",
  exp_gif: "GIF (max. 15 s)", exp_send: "Send to Discord", exporting: "Exporting …", discord_ready: "Copied – paste into Discord with Ctrl+V",
  sending: "Sending to Discord …", sent: "Sent to Discord", crop_hint: "Drag the frame to choose the cut-out", crop_save: "Save vertical",
  g_auto: "Automatic clips", s_autoclips: "Clip kills automatically", h_autoclips: "Only the moments you pick are saved",
  h_auto_valo: "Reads the kill feed on screen – turn off streamer mode in the game",
  s_riot_name: "Your Riot name", h_riot_name: "For VALORANT: as shown in the kill feed, without #tag", riot_name_ph: "Name",
  cs2_ok: "CS2 set up – active from the next CS2 start", cs2_missing: "CS2 not found", cs2_error: "CS2: {e}",
  g_share: "Sharing", s_webhook: "Discord webhook", h_webhook: "Server settings → Integrations → Webhooks → Copy URL",
  g_storage: "Storage", s_cleanup_days: "Delete old clips", s_cleanup_gb: "Folder at most", h_cleanup: "Favorites are never deleted; everything goes to the recycle bin",
  never: "Never", after_days: "after {n} days", unlimited: "Unlimited", cleanup_now: "Clean up now", cleanup_done: "{n} files removed ({size})",
  s_hotkey_long: "Long clip", h_hotkey_long: "Second hotkey for longer clips", s_long_len: "Long clip length",
  s_hotkey_shot: "Screenshot", h_hotkey_shot: "Picture of the game in Clips\\Screenshots",
  s_window: "Record only the game window", h_window: "Notifications and other windows stay out",
  s_tracks: "Separate audio tracks", h_tracks: "Game and microphone also on their own, for editing",
  s_overlay: "In-game notice", h_overlay: "Small message top right when a clip was saved",
});

// Texts added in 2.5.
Object.assign(STR.de, {
  fx_edit: "Bearbeiten", fx_slow: "Zeitlupe", fx_zoom: "Zoom", fx_text: "Text", fx_close: "Schließen",
  fx_srt: "Untertitel", fx_srt_tip: "Untertitel aus einer .srt-Datei laden",
  fx_save: "Mit Effekten speichern", fx_hint: "Bereich mit den Griffen wählen, dann einen Effekt hinzufügen",
  fx_count: "{n} Effekte", fx_count_one: "1 Effekt", fx_remove: "Entfernen", fx_edit_text: "Text ändern", fx_play_here: "Hier abspielen",
  fx_discard_title: "Effekte verwerfen?", fx_discard_body: "Die Effekte sind noch nicht gespeichert.", fx_discard_ok: "Verwerfen",
  fx_text_title: "Text einfügen", fx_text_edit_title: "Text ändern", fx_text_ph: "z. B. ACE! oder ein Untertitel",
  fx_text_hint: "Strg+Enter fügt ein, Enter macht eine neue Zeile.",
  fx_pos: "Position", pos_top: "Oben", pos_middle: "Mitte", pos_bottom: "Unten",
  fx_size: "Größe", size_s: "Klein", size_m: "Mittel", size_l: "Groß", fx_add: "Hinzufügen", fx_srt_none: "Keine Untertitel in der Datei gefunden",
  fx_srt_loaded: "{n} Untertitel geladen",
  zoom_hint: "Ausschnitt wählen, in den hineingezoomt wird", zoom_save: "Zoom hinzufügen",
  crop_next: "Weiter",
  up_youtube: "Auf YouTube hochladen", up_shorts: "YouTube Shorts (9:16)", up_tiktok: "TikTok (9:16)",
  up_preparing: "Bereite den Upload vor …", up_title: "Hochladen auf {site}",
  up_step1: "Die Upload-Seite ist im Browser offen. Melde dich dort an, falls nötig.",
  up_step2: "Klick auf „Dateien auswählen“.", up_step2_tt: "Klick auf „Video auswählen“.",
  up_step3: "Im Fenster Strg+V drücken, dann Enter – der Clip ist schon kopiert.",
  up_drag: "Oder zieh die Datei aus dem Ordner ins Browserfenster.", up_reveal: "Im Ordner zeigen",
  phone_send: "Aufs Handy", phone_title: "Aufs Handy laden",
  phone_scan: "Handy im selben WLAN: Kamera auf den Code richten und den Link öffnen.",
  phone_firewall: "Fragt Windows nach der Firewall, auf „Zulassen“ klicken.",
  phone_end: "Die Freigabe endet, sobald du dieses Fenster schließt.",
  phone_files: "{n} Dateien freigegeben", phone_files_one: "1 Datei freigegeben", done: "Fertig",
  g_bestof: "Best-of", s_bestof: "Best-of jede Woche", h_bestof: "Montags eine Montage aus Favoriten und Auto-Clips der Vorwoche",
  bestof_now: "Jetzt erstellen", s_bestof_now: "Best-of erstellen", fx_sel_hint: "Griffe ziehen, um den Bereich für einen Effekt zu wählen", h_bestof_now: "Aus den letzten 7 Tagen", bestof_making: "Wird erstellt …",
});
Object.assign(STR.en, {
  fx_edit: "Edit", fx_slow: "Slow motion", fx_zoom: "Zoom", fx_text: "Text", fx_close: "Close",
  fx_srt: "Subtitles", fx_srt_tip: "Load subtitles from an .srt file",
  fx_save: "Save with effects", fx_hint: "Pick a range with the handles, then add an effect",
  fx_count: "{n} effects", fx_count_one: "1 effect", fx_remove: "Remove", fx_edit_text: "Change text", fx_play_here: "Play from here",
  fx_discard_title: "Discard effects?", fx_discard_body: "The effects are not saved yet.", fx_discard_ok: "Discard",
  fx_text_title: "Add text", fx_text_edit_title: "Change text", fx_text_ph: "e.g. ACE! or a subtitle",
  fx_text_hint: "Ctrl+Enter adds it, Enter starts a new line.",
  fx_pos: "Position", pos_top: "Top", pos_middle: "Middle", pos_bottom: "Bottom",
  fx_size: "Size", size_s: "Small", size_m: "Medium", size_l: "Large", fx_add: "Add", fx_srt_none: "No subtitles found in the file",
  fx_srt_loaded: "{n} subtitles loaded",
  zoom_hint: "Choose the part to zoom into", zoom_save: "Add zoom",
  crop_next: "Next",
  up_youtube: "Upload to YouTube", up_shorts: "YouTube Shorts (9:16)", up_tiktok: "TikTok (9:16)",
  up_preparing: "Getting the upload ready …", up_title: "Upload to {site}",
  up_step1: "The upload page is open in your browser. Sign in there if needed.",
  up_step2: "Click “Select files”.", up_step2_tt: "Click “Select video”.",
  up_step3: "Press Ctrl+V in the window, then Enter – the clip is already copied.",
  up_drag: "Or drag the file from its folder into the browser window.", up_reveal: "Show in folder",
  phone_send: "To phone", phone_title: "Send to your phone",
  phone_scan: "Phone on the same Wi-Fi: point the camera at the code and open the link.",
  phone_firewall: "If Windows asks about the firewall, click “Allow”.",
  phone_end: "Sharing ends as soon as you close this window.",
  phone_files: "{n} files shared", phone_files_one: "1 file shared", done: "Done",
  g_bestof: "Best-of", s_bestof: "Best-of every week", h_bestof: "On Mondays, a montage of last week's favorites and auto clips",
  bestof_now: "Create now", s_bestof_now: "Create a best-of", fx_sel_hint: "Drag the handles to pick the range for an effect", h_bestof_now: "From the last 7 days", bestof_making: "Creating …",
});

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
const NUMPAD_NAMES = { numadd: "Num +", numsub: "Num −", nummul: "Num *", numdiv: "Num /", numdec: "Num ,", numenter: "Num Enter" };
const fmtKey = (p) => NUMPAD_NAMES[p] || (/^num\d$/.test(p) ? `Num ${p.slice(3)}` : p.length > 1 ? p[0].toUpperCase() + p.slice(1) : p.toUpperCase());
const fmtHotkey = (hk) => hk.split("+").map(fmtKey).join("\u00a0+\u00a0");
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
function toast(text, sticky = false) {
  const el = $("#toast");
  el.textContent = text;
  el.classList.remove("hidden");
  clearTimeout(toastTimer);
  if (!sticky) toastTimer = setTimeout(() => el.classList.add("hidden"), 2600);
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
      // In a text box Enter makes a new line; Ctrl+Enter confirms.
      if (e.key === "Enter" && (e.target.tagName !== "TEXTAREA" || e.ctrlKey)) { e.stopPropagation(); e.preventDefault(); done(field ? field.value : true); }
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
  if (view !== "player") { releaseVideo(); exitCrop(); resetFx(); }
  stopHover();
  state.view = view;
  $$(".view").forEach((v) => v.classList.toggle("active", v.id === `view-${view}`));
  $$(".nav").forEach((n) => n.classList.toggle("active", n.dataset.view === (view === "player" ? "clips" : view)));
  if (view === "clips") loadClips();
}
/** Leave the player, but ask first if there are effects that are not saved yet. */
async function leavePlayerTo(view) {
  if (state.view === "player" && fx.list.length &&
      !(await modal({ title: t("fx_discard_title"), body: t("fx_discard_body"), ok: t("fx_discard_ok") }))) return;
  go(view);
}
$$(".nav").forEach((n) => (n.onclick = () => leavePlayerTo(n.dataset.view)));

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
  const image = c.kind === "image";
  el.className = "clip" + (state.selected === c.path ? " selected" : "") + (state.checked.has(c.path) ? " checked" : "");
  el.dataset.path = c.path;
  el.title = c.file;
  el.innerHTML = `
    <div class="thumb" ${c.thumb ? `style="background-image:url('${fileUrl(c.thumb)}')"` : ""}>
      ${c.duration ? `<span class="dur">${fmtTime(c.duration)}</span>` : ""}
      ${image ? `<span class="badge">${esc(t("screenshot"))}</span>` : ""}
    </div>
    <button class="fav${c.favorite ? " on" : ""}" title="${esc(t("favorite"))}"><i>${c.favorite ? "&#xE735;" : "&#xE734;"}</i></button>
    <span class="check"><i>&#xE73E;</i></span>
    <div class="title">${esc(clipTitle(c))}</div>
    <div class="sub">${niceDate(c.date)} · ${fmtSize(c.size)}</div>
    ${c.tags && c.tags.length ? `<div class="tags">${c.tags.map((x) => `<span class="tag">${esc(x)}</span>`).join("")}</div>` : ""}`;
  el.onclick = (e) => {
    if (e.target.closest(".fav")) return toggleFavorite(c);
    if (e.ctrlKey || e.shiftKey || state.checked.size) return toggleCheck(c);
    openItem(c);
  };
  el.oncontextmenu = (e) => { e.preventDefault(); select(c.path); clipMenu(e.clientX, e.clientY, c.path); };
  if (!image) {
    // Hover preview: the clip plays muted in its tile.
    let timer;
    el.onmouseenter = () => {
      timer = setTimeout(() => {
        const th = el.querySelector(".thumb");
        if (th.querySelector("video")) return;
        const v = document.createElement("video");
        v.muted = true; v.loop = true; v.playsInline = true;
        v.src = fileUrl(c.path);
        th.append(v);
        v.play().catch(() => {});
      }, 350);
    };
    el.onmouseleave = () => { clearTimeout(timer); stopHover(el); };
  }
  return el;
}

/** Stop hover previews (they keep the file open, which blocks rename and delete). */
function stopHover(root = document) {
  root.querySelectorAll(".thumb video").forEach((v) => { v.pause(); v.removeAttribute("src"); v.load(); v.remove(); });
}

const findClip = (path) => state.clips.find((c) => c.path === path) || { path, favorite: false, tags: [], kind: "video" };

async function toggleFavorite(c) {
  c.favorite = !c.favorite;
  await invoke("set_favorite", { path: c.path, on: c.favorite });
  renderGrid();
  if (state.view === "player" && state.current === c.path) markFavButton();
}

function toggleCheck(c) {
  if (state.checked.has(c.path)) state.checked.delete(c.path); else state.checked.add(c.path);
  const el = document.querySelector(`.clip[data-path="${CSS.escape(c.path)}"]`);
  if (el) el.classList.toggle("checked", state.checked.has(c.path));
  renderSelectBar();
}

function renderSelectBar() {
  const n = state.checked.size;
  $("#select-bar").classList.toggle("hidden", n === 0);
  $("#select-count").textContent = t("selected", { n });
  const videos = [...state.checked].filter((p) => findClip(p).kind !== "image").length;
  $("#sel-montage").disabled = videos < 2;
}

function openItem(c) {
  if (c.kind === "image") return viewImage(c);
  openClip(c.path);
}

function viewImage(c) {
  const box = document.createElement("div");
  box.className = "viewer";
  const img = document.createElement("img");
  img.src = fileUrl(c.path);
  box.append(img);
  modal({ title: clipTitle(c), body: box, ok: t("close"), cancel: null });
}

function select(path) {
  state.selected = path;
  $$(".clip").forEach((x) => x.classList.toggle("selected", x.dataset.path === path));
}

async function loadClips() {
  stopHover();
  state.clips = await invoke("list_clips");
  const exists = new Set(state.clips.map((c) => c.path));
  [...state.checked].forEach((p) => exists.has(p) || state.checked.delete(p));
  const games = {};
  state.clips.forEach((c) => (games[c.game] = (games[c.game] || 0) + 1));
  const gf = $("#game-filter"), chosen = gf.value;
  // "*" = all games; "" is the "other" group (clips not named Game_date_time).
  gf.innerHTML = `<option value="*">${esc(t("all_games"))}</option>` +
    Object.keys(games).sort((a, b) => gameName(a).localeCompare(gameName(b)))
      .map((g) => `<option value="${esc(g)}">${esc(gameName(g))} (${games[g]})</option>`).join("");
  gf.value = chosen in games ? chosen : "*";
  $("#sort").innerHTML = ["new", "old", "size", "length", "game"].map((k) => `<option value="${k}">${esc(t("sort_" + k))}</option>`).join("");
  $("#sort").value = state.sort;
  const total = state.clips.reduce((s, c) => s + c.size, 0), n = state.clips.length;
  $("#clips-count").textContent = n ? t(n === 1 ? "clips_count_one" : "clips_count", { n, size: fmtSize(total) }) : "";
  $("#clips-count").title = state.info ? state.info.output_dir : "";
  renderGrid();
  renderSelectBar();
  state.clips.filter((c) => c.kind !== "image" && (!c.thumb || !c.duration)).forEach(queueMeta);
}

function renderGrid() {
  stopHover();
  const q = $("#search").value.trim().toLowerCase(), game = $("#game-filter").value;
  const sorters = {
    new: (a, b) => b.date - a.date,
    old: (a, b) => a.date - b.date,
    size: (a, b) => b.size - a.size,
    length: (a, b) => (b.duration || 0) - (a.duration || 0),
    game: (a, b) => gameName(a.game).localeCompare(gameName(b.game)) || b.date - a.date,
  };
  const shown = state.clips
    .filter((c) => (!q || `${clipTitle(c)} ${c.file} ${(c.tags || []).join(" ")}`.toLowerCase().includes(q))
      && (game === "*" || c.game === game) && (!state.favOnly || c.favorite))
    .sort(sorters[state.sort] || sorters.new);
  const grid = $("#grid");
  grid.replaceChildren(...shown.map(clipCard));
  $("#fav-filter").classList.toggle("on", state.favOnly);
  $("#fav-filter i").innerHTML = state.favOnly ? "&#xE735;" : "&#xE734;";
  const none = state.clips.length === 0;
  $("#empty").classList.toggle("hidden", !none);
  grid.classList.toggle("hidden", none);
  for (const id of [".page-head .search", "#game-filter", "#sort", "#fav-filter"]) $(id).classList.toggle("hidden", none);
}
$("#search").oninput = renderGrid;
$("#game-filter").onchange = renderGrid;
$("#sort").onchange = (e) => { state.sort = e.target.value; renderGrid(); };
$("#fav-filter").onclick = () => { state.favOnly = !state.favOnly; renderGrid(); };
$("#sel-clear").onclick = () => { state.checked.clear(); renderGrid(); renderSelectBar(); };
$("#sel-delete").onclick = async () => {
  const paths = [...state.checked];
  if (!(await modal({ title: t("p_delete"), body: t("delete_many", { n: paths.length }), ok: t("delete_ok") }))) return;
  stopHover();
  for (const path of paths) await invoke("clip_action", { action: "delete", path }).catch(() => {});
  state.checked.clear();
  loadClips();
};
$("#sel-montage").onclick = async () => {
  const paths = state.clips.filter((c) => state.checked.has(c.path) && c.kind !== "image")
    .sort((a, b) => a.date - b.date).map((c) => c.path); // oldest first = story order
  toast(t("montage_busy"), true);
  $("#select-bar").classList.add("busy");
  try {
    const out = await run("make_montage", { paths });
    state.checked.clear();
    toast(t("montage_done"));
    await loadClips();
    openClip(out);
  } catch { $("#toast").classList.add("hidden"); }
  $("#select-bar").classList.remove("busy");
};
$("#open-folder").onclick = () => invoke("clip_action", { action: "folder", path: "" });
$("#sel-phone").onclick = () => {
  const paths = state.clips.filter((c) => state.checked.has(c.path)).sort((a, b) => b.date - a.date).map((c) => c.path);
  if (paths.length) phoneShare(paths);
};

/** Share files with a phone in the home network: QR code dialog, sharing ends when it closes. */
async function phoneShare(paths) {
  stopHover();
  let info;
  try { info = await run("phone_share", { paths }); } catch { return; }
  const box = document.createElement("div");
  box.className = "phone";
  const n = paths.length;
  box.innerHTML = `<div class="qr">${info.qr}</div><div class="phone-text">
    <p>${esc(t("phone_scan"))}</p><p class="url">${esc(info.url)}</p>
    <p class="muted">${esc(t(n === 1 ? "phone_files_one" : "phone_files", { n }))}</p>
    <p class="muted">${esc(t("phone_firewall"))}</p><p class="muted">${esc(t("phone_end"))}</p></div>`;
  try { await modal({ title: t("phone_title"), body: box, ok: t("done"), cancel: null }); }
  finally { invoke("phone_stop"); }
}

/** Ready a clip for YouTube / Shorts / TikTok, open the upload page and explain the last steps. */
async function upload(path, target, x = 0.5) {
  const [start, end] = exportRange(path);
  toast(t("up_preparing"), true);
  let out;
  try { out = await run("upload_prepare", { path, target, start, end, x }); }
  catch { $("#toast").classList.add("hidden"); return; }
  $("#toast").classList.add("hidden");
  if (out !== path) loadClips();
  const site = target === "tiktok" ? "TikTok" : target === "shorts" ? "YouTube Shorts" : "YouTube";
  const box = document.createElement("div");
  box.innerHTML = `<ol class="steps"><li>${esc(t("up_step1"))}</li><li>${esc(t(target === "tiktok" ? "up_step2_tt" : "up_step2"))}</li>
    <li>${esc(t("up_step3"))}</li></ol><p class="muted">${esc(t("up_drag"))}</p>`;
  const reveal = document.createElement("button");
  reveal.className = "ghost";
  reveal.textContent = t("up_reveal");
  reveal.onclick = () => invoke("clip_action", { action: "reveal", path: out });
  box.append(reveal);
  await modal({ title: t("up_title", { site }), body: box, ok: t("done"), cancel: null });
}

function clipMenu(x, y, path, items = null) {
  const c = findClip(path), video = c.kind !== "image";
  const webhook = state.cfg && state.cfg.discord_webhook;
  const list = items || [
    ["open", "&#xE768;", video ? t("menu_play") : t("view")],
    ["favorite", c.favorite ? "&#xE735;" : "&#xE734;", c.favorite ? t("fav_remove") : t("fav_add")],
    ["tags", "&#xE8EC;", t("edit_tags")],
    ["copy", "&#xE8C8;", t("menu_copy")],
    ["phone", "&#xE8EA;", t("phone_send")],
    ...(video ? [["discord", "&#xE724;", t("exp_discord")]] : []),
    ...(video && webhook ? [["send", "&#xE725;", t("exp_send")]] : []),
    ["reveal", "&#xE838;", t("menu_reveal")],
    ["rename", "&#xE8AC;", t("p_rename")],
    "-",
    ["delete", "&#xE74D;", t("p_delete"), "danger"],
  ];
  const m = $("#menu");
  m.innerHTML = list.map((it) => it === "-" ? "<hr>"
    : `<button data-a="${it[0]}" class="${it[3] || ""}"><i>${it[1]}</i>${esc(it[2])}</button>`).join("");
  m.classList.remove("hidden");
  m.style.left = `${Math.min(x, innerWidth - m.offsetWidth - 8)}px`;
  m.style.top = `${Math.min(y, innerHeight - m.offsetHeight - 8)}px`;
  m.onclick = (e) => {
    const a = e.target.closest("button")?.dataset.a;
    m.classList.add("hidden");
    if (a === "open") openItem(c); else if (a) clipAction(a, path);
  };
}
document.addEventListener("click", (e) => { if (!e.target.closest("#menu")) $("#menu").classList.add("hidden"); });
document.addEventListener("contextmenu", (e) => { if (!e.target.closest(".clip")) e.preventDefault(); });

async function clipAction(act, path) {
  stopHover();
  const name = path.split("\\").pop();
  const c = findClip(path);
  const inPlayer = state.view === "player" && state.current === path;
  if (act === "favorite") return toggleFavorite(c);
  if (act === "tags") {
    const v = await modal({ title: t("edit_tags"), body: t("tags_hint"), input: (c.tags || []).join(", ") });
    if (v === null) return;
    c.tags = v.split(",").map((x) => x.trim()).filter(Boolean);
    await invoke("set_tags", { path, tags: c.tags });
    return renderGrid();
  }
  if (act === "discord" || act === "vertical" || act === "gif") return exportClip(path, act);
  if (act === "send") return shareDiscord(path);
  if (act === "phone") return phoneShare([path]);
  if (act === "rename") {
    const stem = name.replace(/\.(mp4|png)$/i, "");
    const v = await modal({ title: t("p_rename"), body: t("rename_body"), input: stem, ok: t("p_rename") });
    if (!v || v === stem) return;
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
    if (inPlayer) releaseVideo();
    try { await run("clip_action", { action: "delete", path }); } catch { return; }
    if (inPlayer) go("clips"); else loadClips();
    return;
  }
  await run("clip_action", { action: act, path });
}

/** Range for exports: the trim selection in the player, else the whole clip. */
function exportRange(path) {
  if (state.view === "player" && state.current === path && tl.dur) return trimmed() ? [tl.a, tl.b] : [0, tl.dur];
  return [0, 1e9];
}

async function exportClip(path, kind, x = 0.5) {
  const [start, end] = exportRange(path);
  toast(t("exporting"), true);
  try {
    const out = await run("export_clip", { path, kind, start, end, x });
    const file = out.split("\\").pop();
    if (kind === "discord") {
      await invoke("clip_action", { action: "copy", path: out });
      toast(t("discord_ready"));
    } else if (kind === "gif") {
      invoke("clip_action", { action: "reveal", path: out });
      toast(t("exported", { f: file }));
    } else {
      toast(t("exported", { f: file }));
      await loadClips();
      openClip(out);
      return;
    }
    loadClips();
  } catch { $("#toast").classList.add("hidden"); }
}

async function shareDiscord(path) {
  const [start, end] = exportRange(path);
  toast(t("sending"), true);
  try {
    await run("share_discord", { path, start, end });
    toast(t("sent"));
  } catch { $("#toast").classList.add("hidden"); }
}

// ----------------------------------------------------------------- player
const video = $("#video");
const tl = { a: 0, b: 0, dur: 0, drag: null };
const MIN_RANGE = 0.5;

function openClip(path) {
  exitCrop();
  resetFx();
  state.current = path;
  state.selected = path;
  go("player");
  $("#player-title").textContent = path.split("\\").pop().replace(/\.mp4$/i, "");
  video.src = fileUrl(path);
  video.volume = $("#volume").value / 100;
  paintRange($("#volume"));
  markFavButton();
  video.play().catch(() => {});
}

function markFavButton() {
  const on = findClip(state.current).favorite;
  $("#fav-btn").classList.toggle("on", on);
  $("#fav-btn i").innerHTML = on ? "&#xE735;" : "&#xE734;";
}

// --- export menu and the 9:16 cut-out
$("#export-menu").onclick = (e) => {
  e.stopPropagation();
  const r = e.currentTarget.getBoundingClientRect();
  const webhook = state.cfg && state.cfg.discord_webhook;
  clipMenu(r.left, r.bottom + 4, state.current, [
    ["discord", "&#xE724;", t("exp_discord")],
    ["vertical-crop", "&#xE8B3;", t("exp_vertical")],
    ["gif", "&#xE8B9;", t("exp_gif")],
    ...(webhook ? ["-", ["send", "&#xE725;", t("exp_send")]] : []),
    "-",
    ["up-youtube", "&#xE898;", t("up_youtube")],
    ["up-shorts", "&#xE898;", t("up_shorts")],
    ["up-tiktok", "&#xE898;", t("up_tiktok")],
  ]);
  $("#menu").onclick = (ev) => {
    const a = ev.target.closest("button")?.dataset.a;
    $("#menu").classList.add("hidden");
    if (a === "vertical-crop") enterCrop("vertical");
    else if (a === "up-youtube") upload(state.current, "youtube");
    else if (a === "up-shorts") enterCrop("shorts");
    else if (a === "up-tiktok") enterCrop("tiktok");
    else if (a) clipAction(a, state.current);
  };
};

/** Small menu at (x, y) with `items` [[value, icon, label, class?] | "-"]; calls `pick(value)`. */
function popMenu(x, y, items, pick) {
  const m = $("#menu");
  m.innerHTML = items.map((it) => it === "-" ? "<hr>"
    : `<button data-a="${esc(it[0])}" class="${it[3] || ""}"><i>${it[1]}</i>${esc(it[2])}</button>`).join("");
  m.classList.remove("hidden");
  m.style.left = `${Math.min(x, innerWidth - m.offsetWidth - 8)}px`;
  m.style.top = `${Math.max(8, Math.min(y, innerHeight - m.offsetHeight - 8))}px`;
  m.onclick = (e) => {
    const a = e.target.closest("button")?.dataset.a;
    m.classList.add("hidden");
    if (a) pick(a);
  };
}
const fmtNum = (n) => Number(n).toLocaleString(locale());

/** Where the picture sits inside the video element (object-fit: contain). */
function contentRect() {
  const wrap = $("#video-wrap");
  const W = wrap.clientWidth, H = wrap.clientHeight, vw = video.videoWidth || 16, vh = video.videoHeight || 9;
  const sc = Math.min(W / vw, H / vh), dw = vw * sc, dh = vh * sc;
  return { left0: (W - dw) / 2, top0: (H - dh) / 2, dw, dh };
}

// Frame on top of the video: the 9:16 cut-out (vertical export, Shorts, TikTok) or the zoom area.
const crop = { on: false, mode: "vertical", x: 0.5, y: 0.5, factor: 2, range: null, geo: null };
function enterCrop(mode = "vertical", range = null) {
  if (!video.videoWidth) return;
  crop.on = true;
  crop.mode = mode;
  crop.range = range;
  if (mode === "zoom") crop.x = crop.y = 0.5;
  video.pause();
  $("#crop-box").classList.toggle("zoom", mode === "zoom");
  $("#crop-hint").textContent = t(mode === "zoom" ? "zoom_hint" : "crop_hint");
  $("#crop-save span").textContent = t(mode === "zoom" ? "zoom_save" : mode === "vertical" ? "crop_save" : "crop_next");
  $("#zoom-factors").classList.toggle("hidden", mode !== "zoom");
  markZoomFactor();
  $("#crop-box").classList.remove("hidden");
  $("#crop-bar").classList.remove("hidden");
  layoutCrop();
}
function exitCrop() {
  crop.on = false;
  $("#crop-box").classList.add("hidden");
  $("#crop-bar").classList.add("hidden");
}
function layoutCrop() {
  if (!crop.on) return;
  const box = $("#crop-box"), { left0, top0, dw, dh } = contentRect();
  const zoom = crop.mode === "zoom";
  const bw = zoom ? dw / crop.factor : Math.min(dw, (dh * 9) / 16), bh = zoom ? dh / crop.factor : dh;
  crop.geo = { dw, dh, bw, bh };
  Object.assign(box.style, { width: `${bw}px`, height: `${bh}px`, left: `${left0 + (dw - bw) * crop.x}px`,
    top: `${top0 + (dh - bh) * crop.y}px` });
}
function markZoomFactor() {
  $$("#zoom-factors .chip-opt").forEach((b) => {
    b.textContent = `${fmtNum(+b.dataset.f)}×`;
    b.classList.toggle("on", +b.dataset.f === crop.factor);
  });
}
$$("#zoom-factors .chip-opt").forEach((b) => (b.onclick = () => { crop.factor = +b.dataset.f; markZoomFactor(); layoutCrop(); }));
addEventListener("resize", layoutCrop);
(() => {
  const box = $("#crop-box");
  let drag = null;
  const clamp01 = (v) => Math.min(1, Math.max(0, v));
  box.onpointerdown = (e) => { drag = { x: e.clientX, y: e.clientY, sx: crop.x, sy: crop.y }; box.setPointerCapture(e.pointerId); };
  box.onpointermove = (e) => {
    if (!drag || !crop.geo) return;
    const rx = crop.geo.dw - crop.geo.bw, ry = crop.geo.dh - crop.geo.bh;
    crop.x = rx > 0.5 ? clamp01(drag.sx + (e.clientX - drag.x) / rx) : 0.5;
    crop.y = ry > 0.5 ? clamp01(drag.sy + (e.clientY - drag.y) / ry) : 0.5;
    layoutCrop();
  };
  box.onpointerup = () => (drag = null);
})();
$("#crop-cancel").onclick = exitCrop;
$("#crop-save").onclick = () => {
  const { mode, x, y, factor, range } = crop;
  exitCrop();
  if (mode === "zoom") addFx({ kind: "zoom", start: range[0], end: range[1], factor, x, y });
  else if (mode === "vertical") exportClip(state.current, "vertical", x);
  else upload(state.current, mode, x);
};

// ---------------------------------------------------------------- effects
// Slow motion, zoom and texts. The player previews them live; "Save with effects" renders a new clip.
const fx = { on: false, list: [], textKey: "", zoomCss: "" };
const FX_SIZE = { s: 0.045, m: 0.07, l: 0.1 };

function openFx() {
  fx.on = true;
  $("#fx-bar").classList.remove("hidden");
  $("#edit-btn").classList.add("on");
  drawFx();
}
function closeFxBar() {
  fx.on = false;
  $("#fx-bar").classList.add("hidden");
  $("#edit-btn").classList.remove("on");
  exitCrop();
  drawFx();
}
/** Forget all effects (new clip, or leaving the player). */
function resetFx() {
  fx.list = [];
  closeFxBar();
  video.playbackRate = 1;
  video.style.transform = "";
  fx.zoomCss = "";
  $("#fx-texts").replaceChildren();
  fx.textKey = "";
}
$("#edit-btn").onclick = () => (fx.on ? $("#fx-close").onclick() : openFx());
$("#fx-close").onclick = async () => {
  if (fx.list.length && !(await modal({ title: t("fx_discard_title"), body: t("fx_discard_body"), ok: t("fx_discard_ok") }))) return;
  resetFx();
};

/** Range for a new effect: the selection, or 3 s from the playhead. */
function fxRange() {
  if (trimmed()) return [tl.a, tl.b];
  const a = Math.max(0, Math.min(video.currentTime, tl.dur - 3));
  return [a, Math.min(tl.dur, a + 3)];
}
function addFx(e) {
  fx.list.push(e);
  if (trimmed()) setRange(0, tl.dur); // ready for the next range
  drawFx();
}
function fxLabel(e) {
  if (e.kind === "slow") return `${t("fx_slow")} ${fmtNum(e.speed)}×`;
  if (e.kind === "zoom") return `${t("fx_zoom")} ${fmtNum(e.factor)}×`;
  return e.text.split("\n")[0];
}
/** Effect bars under the timeline (rows so that they never overlap) and the edit bar. */
function drawFx() {
  const lane = $("#fx-lane");
  lane.classList.toggle("hidden", !fx.list.length || !tl.dur);
  const rows = [];
  const items = fx.list.map((e, i) => ({ e, i })).sort((a, b) => a.e.start - b.e.start);
  for (const it of items) {
    let r = rows.findIndex((end) => end <= it.e.start + 1e-3);
    if (r < 0) { r = rows.length; rows.push(0); }
    rows[r] = it.e.end;
    it.row = r;
  }
  lane.style.height = `${rows.length * 22}px`;
  lane.replaceChildren(...items.map(({ e, i, row }) => {
    const b = document.createElement("button");
    b.className = `fx-item ${e.kind}`;
    Object.assign(b.style, { left: `${(100 * e.start) / tl.dur}%`, width: `${(100 * (e.end - e.start)) / tl.dur}%`, top: `${row * 22}px` });
    b.textContent = fxLabel(e);
    b.title = `${fxLabel(e)} · ${fmtTime(e.start)} – ${fmtTime(e.end)}`;
    b.onclick = (ev) => { ev.stopPropagation(); fxItemMenu(ev.clientX, ev.clientY, i); };
    return b;
  }));
  const n = fx.list.length;
  $("#fx-hint").textContent = n ? t(n === 1 ? "fx_count_one" : "fx_count", { n }) : t("fx_hint");
  $("#fx-save").disabled = !n || $("#fx-save").dataset.busy === "1";
  $("#export").classList.toggle("hidden", fx.on); // the handles pick effect ranges while editing
}
function fxItemMenu(x, y, i) {
  const e = fx.list[i];
  popMenu(x, y, [
    ["play", "&#xE768;", t("fx_play_here")],
    ...(e.kind === "text" ? [["edit", "&#xE8AC;", t("fx_edit_text")]] : []),
    "-",
    ["remove", "&#xE74D;", t("fx_remove"), "danger"],
  ], async (a) => {
    if (a === "play") { video.currentTime = e.start; video.play(); }
    if (a === "remove") { fx.list.splice(i, 1); drawFx(); }
    if (a === "edit") {
      const v = await textDialog(e);
      if (v) { Object.assign(e, v); drawFx(); }
    }
  });
}

$("#fx-slow").onclick = (ev) => {
  ev.stopPropagation();
  const r = ev.currentTarget.getBoundingClientRect(), range = fxRange();
  popMenu(r.left, r.bottom + 4, [["0.5", "&#xE916;", `${fmtNum(0.5)}×`], ["0.25", "&#xE916;", `${fmtNum(0.25)}×`]],
    (a) => addFx({ kind: "slow", start: range[0], end: range[1], speed: +a }));
};
$("#fx-zoom").onclick = () => enterCrop("zoom", fxRange());
$("#fx-text").onclick = async () => {
  const range = fxRange();
  const v = await textDialog();
  if (v) addFx({ kind: "text", start: range[0], end: range[1], ...v });
};

/** Text dialog: text, position, size. Returns { text, pos, size } or null. */
async function textDialog(init = null) {
  const box = document.createElement("div");
  box.className = "fx-form";
  const opts = (list, cur) => list.map(([v, l]) => `<option value="${v}"${v === cur ? " selected" : ""}>${esc(l)}</option>`).join("");
  box.innerHTML = `<textarea rows="3" spellcheck="false" placeholder="${esc(t("fx_text_ph"))}"></textarea>
    <div class="fx-row"><span>${esc(t("fx_pos"))}</span><select class="fx-pos">${opts([["top", t("pos_top")], ["middle", t("pos_middle")], ["bottom", t("pos_bottom")]], init ? init.pos : "bottom")}</select>
    <span>${esc(t("fx_size"))}</span><select class="fx-size">${opts([["s", t("size_s")], ["m", t("size_m")], ["l", t("size_l")]], init ? init.size : "m")}</select></div>
    <div class="hint">${esc(t("fx_text_hint"))}</div>`;
  const ta = box.querySelector("textarea");
  ta.value = init ? init.text : "";
  const shown = modal({ title: t(init ? "fx_text_edit_title" : "fx_text_title"), body: box, ok: t(init ? "ok" : "fx_add") });
  ta.focus();
  if (!(await shown)) return null;
  const text = ta.value.trim();
  return text ? { text, pos: box.querySelector(".fx-pos").value, size: box.querySelector(".fx-size").value } : null;
}

/** Subtitles from an .srt file: one bottom text per entry. */
function parseSrt(src) {
  const out = [];
  const time = (s) => { const m = s.trim().match(/^(\d+):(\d{1,2}):(\d{1,2})[,.](\d{1,3})$/); return m ? +m[1] * 3600 + +m[2] * 60 + +m[3] + +m[4].padEnd(3, "0") / 1000 : null; };
  for (const block of src.replace(/^﻿/, "").replace(/\r/g, "").split(/\n\s*\n/)) {
    const lines = block.split("\n").filter((l) => l.trim() !== "");
    const at = lines.findIndex((l) => l.includes("-->"));
    if (at < 0) continue;
    const [a, b] = lines[at].split("-->").map((s) => time(s.split(" ").filter(Boolean)[0] || ""));
    const text = lines.slice(at + 1).join("\n").replace(/<[^>]+>/g, "").replace(/\{\\[^}]*\}/g, "").trim();
    if (a != null && b != null && b > a && text) out.push({ kind: "text", start: a, end: b, text, pos: "bottom", size: "s" });
  }
  return out;
}
$("#fx-srt").onclick = () => $("#fx-srt-file").click();
$("#fx-srt-file").onchange = async (e) => {
  const file = e.target.files[0];
  e.target.value = "";
  if (!file) return;
  const subs = parseSrt(await file.text()).filter((s) => s.start < tl.dur)
    .map((s) => ({ ...s, end: Math.min(s.end, tl.dur) }));
  if (!subs.length) return toast(t("fx_srt_none"));
  fx.list.push(...subs);
  drawFx();
  toast(t("fx_srt_loaded", { n: subs.length }));
};

$("#fx-save").onclick = async () => {
  if (!fx.list.length || !state.current) return;
  const btn = $("#fx-save"), label = $("#fx-save span");
  btn.dataset.busy = "1";
  btn.disabled = true;
  label.textContent = t("exporting");
  video.pause();
  toast(t("exporting"), true);
  try {
    const out = await run("render_edit", { path: state.current, effects: fx.list });
    resetFx();
    toast(t("exported", { f: out.split("\\").pop() }));
    await loadClips();
    openClip(out);
  } catch { $("#toast").classList.add("hidden"); }
  btn.dataset.busy = "0";
  label.textContent = t("fx_save");
  drawFx();
};

/** Live preview: speed, zoom (same easing as the export) and texts at the current time. */
function fxPreview() {
  requestAnimationFrame(fxPreview);
  if (state.view !== "player" || !tl.dur) return;
  const now = video.currentTime;
  let rate = 1;
  for (const e of fx.list) if (e.kind === "slow" && now >= e.start && now < e.end) rate = Math.min(rate, e.speed);
  if (video.playbackRate !== rate) video.playbackRate = rate;
  const rect = contentRect();
  const z = crop.on ? null : fx.list.find((e) => e.kind === "zoom" && now >= e.start && now < e.end);
  let css = "";
  if (z) {
    const r = Math.min(0.3, Math.max(0.01, (z.end - z.start) / 3));
    const k = Math.min(1, Math.max(0, Math.min((now - z.start) / r, (z.end - now) / r)));
    const zoom = 1 + (z.factor - 1) * k * k * (3 - 2 * k);
    css = `${rect.left0 + z.x * rect.dw}px ${rect.top0 + z.y * rect.dh}px|scale(${zoom.toFixed(4)})`;
  }
  if (css !== fx.zoomCss) {
    fx.zoomCss = css;
    const [origin, transform] = css ? css.split("|") : ["", ""];
    video.style.transformOrigin = origin;
    video.style.transform = transform;
  }
  const active = fx.list.filter((e) => e.kind === "text" && now >= e.start && now < e.end);
  const key = `${active.map((e) => fx.list.indexOf(e)).join(",")}|${rect.left0}|${rect.top0}|${rect.dw}|${rect.dh}|${active.map((e) => e.text + e.pos + e.size).join("|")}`;
  if (key === fx.textKey) return;
  fx.textKey = key;
  const box = $("#fx-texts");
  Object.assign(box.style, { left: `${rect.left0}px`, top: `${rect.top0}px`, width: `${rect.dw}px`, height: `${rect.dh}px` });
  box.replaceChildren(...active.map((e) => {
    const d = document.createElement("div");
    const fs = Math.max(6, rect.dh * (FX_SIZE[e.size] || FX_SIZE.m)), bw = Math.max(1, fs * 0.07);
    d.className = `fx-txt ${e.pos}`;
    d.textContent = e.text;
    d.style.fontSize = `${fs}px`;
    d.style.textShadow = [[-1, -1], [1, -1], [-1, 1], [1, 1], [0, -1.4], [0, 1.4], [-1.4, 0], [1.4, 0]]
      .map(([x, y]) => `${x * bw}px ${y * bw}px 0 rgba(0,0,0,.85)`).join(",") + `,0 ${bw * 1.5}px ${bw * 2}px rgba(0,0,0,.4)`;
    if (e.pos === "top") d.style.top = `${rect.dh * 0.06}px`;
    else if (e.pos === "bottom") d.style.bottom = `${rect.dh * 0.06}px`;
    return d;
  }));
}
requestAnimationFrame(fxPreview);
video.preservesPitch = false; // slow motion sounds deeper, like the export
function releaseVideo() {
  video.pause();
  video.removeAttribute("src");
  video.load();
}
video.onloadedmetadata = () => { tl.dur = video.duration; tl.a = 0; tl.b = tl.dur; drawTimeline(); drawFx(); };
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
    : t(fx.on ? "fx_sel_hint" : "sel_hint");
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
$("#back").onclick = () => leavePlayerTo("clips");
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
    escape: () => (crop.on ? exitCrop() : leavePlayerTo("clips")) };
  if (actions[k]) { e.preventDefault(); actions[k](); }
});

// --------------------------------------------------------------- settings
const paintRange = (el) => el.style.setProperty("--p", `${((el.value - el.min) / (el.max - el.min)) * 100}%`);
let autostartSaved = false;
const hotkeys = { hotkey: "", hotkey_long: "", hotkey_screenshot: "" };
let themeValue = "dark";
let devices = [[], []];
let monitors = [];

function row(label, hint, ctl, id = "") {
  return `<div class="srow"${id ? ` id="${id}"` : ""}><div class="label">${esc(label)}${hint ? `<div class="hint"${id ? ` id="${id}-hint"` : ""}>${esc(hint)}</div>` : ""}</div><div class="ctl">${ctl}</div></div>`;
}
const sw = (id) => `<label class="switch"><input type="checkbox" id="${id}"><span></span></label>`;
const sel = (id, opts, cls = "") => `<select id="${id}" class="${cls}">${opts.map(([v, l]) => `<option value="${esc(v)}">${esc(l)}</option>`).join("")}</select>`;
/** Toggle chips for the auto-clip categories of one game. */
const chips = (game, opts) => `<div class="chips" data-game="${game}">${opts.map(([v, l]) =>
  `<button class="chip-opt" data-cat="${v}">${esc(l)}</button>`).join("")}</div>`;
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
  const longSecs = [60, 90, 120, 180, 300, 600];
  if (!longSecs.includes(cfg.clip_seconds_long)) longSecs.push(cfg.clip_seconds_long);
  const monOpts = [["auto", t("mon_auto")], ...monitors.map((m) =>
    [String(m.index), t("mon_label", { n: m.index + 1, w: m.width, h: m.height }) + (m.primary ? t("mon_primary") : "")])];
  if (!monitors.some((m) => m.index === cfg.monitor)) monOpts.push([String(cfg.monitor), `Monitor ${cfg.monitor + 1}`]);
  const cs2 = state.info ? state.info.cs2 : "";
  const cs2Text = cs2 === "ok" ? t("cs2_ok") : cs2 === "missing" ? t("cs2_missing") : cs2 ? t("cs2_error", { e: cs2 }) : "";
  const hkBtn = (id) => `<button id="${id}" class="hotkey-btn"></button>`;

  $("#settings-groups").innerHTML =
    group(t("g_general"), [
      row(t("s_theme"), "", themePicker()),
      row(t("s_lang"), "", sel("language", [["auto", t("lang_auto")], ["de", "Deutsch"], ["en", "English"]], "narrow")),
      row(t("s_autogame"), t("h_autogame"), sw("auto_game")),
      row(t("s_start"), t("h_start"), sw("start_buffer_on_launch")),
      row(t("s_sound"), t("h_sound"), sw("sound_feedback")),
      row(t("s_overlay"), t("h_overlay"), sw("overlay")),
      row(t("s_autostart"), t("h_autostart"), sw("autostart")),
    ]) +
    group(t("g_capture"), [
      row(t("s_hotkey"), t("h_hotkey"), hkBtn("hotkey")),
      row(t("s_clip_len"), "", sel("clip_seconds", secs.sort((a, b) => a - b).map((s) => [s, `${s} s`]), "narrow")),
      row(t("s_hotkey_long"), t("h_hotkey_long"), hkBtn("hotkey_long")),
      row(t("s_long_len"), "", sel("clip_seconds_long", longSecs.sort((a, b) => a - b).map((s) => [s, s >= 120 ? `${s / 60} min` : `${s} s`]), "narrow")),
      row(t("s_hotkey_shot"), t("h_hotkey_shot"), hkBtn("hotkey_screenshot")),
      row(t("s_buffer"), t("h_buffer"), `<input id="buffer_seconds" type="number" min="30" max="1800" step="30" class="narrow"><span class="unit">s</span>`),
      row(t("s_folder"), "", `<input id="output_dir" class="path">`),
    ]) +
    group(t("g_auto"), [
      row(t("s_autoclips"), t("h_autoclips"), sw("auto_clips")),
      row("Counter-Strike 2", cs2Text, chips("cs2", [["knife", "Knife"], ["1k", "1K"], ["2k", "2K"], ["3k", "3K"], ["4k", "4K"], ["ace", "Ace"]])),
      row("League of Legends", "", chips("lol", [["1k", "Kill"], ["2k", "Double"], ["3k", "Triple"], ["4k", "Quadra"], ["ace", "Penta"]])),
      row("VALORANT", t("h_auto_valo"), chips("valorant", [["1k", "1K"], ["2k", "2K"], ["3k", "3K"], ["4k", "4K"], ["ace", "Ace"]])),
      row(t("s_riot_name"), t("h_riot_name"), `<input id="riot_name" class="narrow" style="width:200px" placeholder="${esc(t("riot_name_ph"))}" spellcheck="false">`),
    ]) +
    group(t("g_video"), [
      row(t("s_monitor"), "", `${sel("monitor", monOpts)}<button id="preview" class="ghost">${esc(t("preview"))}</button>`),
      row(t("s_window"), t("h_window"), sw("capture_window")),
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
      row(t("s_tracks"), t("h_tracks"), sw("separate_tracks")),
    ]) +
    group(t("g_share"), [
      row(t("s_webhook"), t("h_webhook"), `<input id="discord_webhook" class="path" placeholder="https://discord.com/api/webhooks/…" spellcheck="false">`),
    ]) +
    group(t("g_storage"), [
      row(t("s_cleanup_days"), "", sel("cleanup_days", [[0, t("never")], ...[7, 14, 30, 60, 90].map((n) => [n, t("after_days", { n })])], "narrow")),
      row(t("s_cleanup_gb"), t("h_cleanup"), sel("cleanup_max_gb", [[0, t("unlimited")], ...[10, 25, 50, 100, 250].map((n) => [n, `${n} GB`])], "narrow")),
      row("", "", `<span class="muted" id="cleanup-result"></span><button id="cleanup-now" class="ghost">${esc(t("cleanup_now"))}</button>`),
    ]) +
    group(t("g_bestof"), [
      row(t("s_bestof"), t("h_bestof"), sw("bestof_weekly")),
      row(t("s_bestof_now"), t("h_bestof_now"), `<span class="muted" id="bestof-result"></span><button id="bestof-now" class="ghost">${esc(t("bestof_now"))}</button>`),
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
  for (const id of ["hotkey", "hotkey_long", "hotkey_screenshot"]) $(`#${id}`).onclick = () => captureHotkey(id);
  $$("#settings-groups .chip-opt").forEach((b) => (b.onclick = () => { b.classList.toggle("on"); setDirty(true); }));
  $("#bestof-now").onclick = async () => {
    const btn = $("#bestof-now"), out = $("#bestof-result");
    btn.disabled = true;
    out.textContent = t("bestof_making");
    try {
      const p = await invoke("make_bestof");
      out.textContent = "";
      await loadClips();
      openClip(p);
    } catch (e) { out.textContent = String(e); }
    btn.disabled = false;
  };
  $("#cleanup-now").onclick = async () => {
    const [n, bytes] = await invoke("cleanup_now");
    $("#cleanup-result").textContent = t("cleanup_done", { n, size: fmtSize(bytes) });
    loadClips();
  };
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
  for (const k of ["language", "clip_seconds", "clip_seconds_long", "buffer_seconds", "output_dir", "fps", "codec", "encoder",
    "quality", "max_bitrate_mbps", "game_audio_device", "mic_device", "discord_webhook", "cleanup_days", "cleanup_max_gb"]) $(`#${k}`).value = c[k];
  for (const k of ["draw_mouse", "game_audio", "mic", "start_buffer_on_launch", "sound_feedback", "auto_game", "bitrate_auto",
    "update_check", "overlay", "auto_clips", "capture_window", "separate_tracks", "bestof_weekly"]) $(`#${k}`).checked = c[k];
  $("#monitor").value = c.monitor_auto ? "auto" : String(c.monitor);
  $("#riot_name").value = c.riot_name || "";
  for (const [game, list] of [["cs2", c.auto_cs2 || []], ["lol", c.auto_lol || []], ["valorant", c.auto_valorant || []]]) {
    $$(`.chips[data-game="${game}"] .chip-opt`).forEach((b) => b.classList.toggle("on", list.includes(b.dataset.cat)));
  }
  $("#autostart").checked = autostartSaved;
  $("#game_volume").value = Math.round(c.game_volume * 100);
  $("#mic_volume").value = Math.round(c.mic_volume * 100);
  hotkeys.hotkey = c.hotkey;
  hotkeys.hotkey_long = c.hotkey_long;
  hotkeys.hotkey_screenshot = c.hotkey_screenshot;
  for (const id of Object.keys(hotkeys)) $(`#${id}`).textContent = hotkeys[id] ? fmtHotkey(hotkeys[id]) : "–";
  themeValue = c.theme;
  state.previewTheme = null;
  applyTheme(themeValue);
  markTheme();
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
    hotkey: hotkeys.hotkey,
    hotkey_long: hotkeys.hotkey_long,
    hotkey_screenshot: hotkeys.hotkey_screenshot,
    clip_seconds: n("clip_seconds"),
    clip_seconds_long: n("clip_seconds_long"),
    buffer_seconds: Math.max(30, n("buffer_seconds")),
    output_dir: $("#output_dir").value.trim() || state.cfg.output_dir,
    monitor_auto: mon === "auto",
    monitor: mon === "auto" ? state.cfg.monitor : parseInt(mon, 10) || 0,
    capture_window: $("#capture_window").checked,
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
    separate_tracks: $("#separate_tracks").checked,
    start_buffer_on_launch: $("#start_buffer_on_launch").checked,
    sound_feedback: $("#sound_feedback").checked,
    overlay: $("#overlay").checked,
    auto_clips: $("#auto_clips").checked,
    auto_cs2: $$('.chips[data-game="cs2"] .chip-opt.on').map((b) => b.dataset.cat),
    auto_lol: $$('.chips[data-game="lol"] .chip-opt.on').map((b) => b.dataset.cat),
    auto_valorant: $$('.chips[data-game="valorant"] .chip-opt.on').map((b) => b.dataset.cat),
    riot_name: $("#riot_name").value.split("#")[0].trim(),
    discord_webhook: $("#discord_webhook").value.trim(),
    cleanup_days: n("cleanup_days"),
    cleanup_max_gb: n("cleanup_max_gb"),
    bestof_weekly: $("#bestof_weekly").checked,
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

async function captureHotkey(id) {
  const btn = $(`#${id}`);
  btn.classList.add("capturing");
  btn.textContent = t("hotkey_press");
  await invoke("hotkey_capture", { active: true });
  const named = { " ": "space", pageup: "pageup", pagedown: "pagedown", home: "home", end: "end", insert: "insert",
    delete: "delete", printscreen: "print", pause: "pause", scrolllock: "scrolllock", arrowleft: "left",
    arrowright: "right", arrowup: "up", arrowdown: "down" };
  const numpadCodes = { NumpadAdd: "numadd", NumpadSubtract: "numsub", NumpadMultiply: "nummul",
    NumpadDivide: "numdiv", NumpadDecimal: "numdec", NumpadComma: "numdec", NumpadEnter: "numenter" };
  const onKey = async (e) => {
    e.preventDefault();
    e.stopPropagation();
    const k = e.key.toLowerCase();
    if (["shift", "control", "alt", "meta", "altgraph"].includes(k)) return;
    let name = null;
    if (k === "escape") name = "";
    // Numpad by physical key (e.code), so it works the same with NumLock on or off.
    else if (/^Numpad\d$/.test(e.code)) name = "num" + e.code.slice(6);
    else if (numpadCodes[e.code]) name = numpadCodes[e.code];
    else if (/^f([1-9]|1\d|2[0-4])$/.test(k)) name = k;
    else if (/^Key[A-Z]$/.test(e.code)) name = e.code.slice(3).toLowerCase();
    else if (/^Digit\d$/.test(e.code)) name = e.code.slice(5);
    else if (named[k]) name = named[k];
    if (name === null) return;
    document.removeEventListener("keydown", onKey, true);
    if (name) {
      const mods = [e.ctrlKey && "ctrl", e.altKey && "alt", e.shiftKey && "shift", e.metaKey && "win"].filter(Boolean);
      const combo = [...mods, name].join("+");
      if (combo !== hotkeys[id]) { hotkeys[id] = combo; setDirty(true); }
    }
    btn.classList.remove("capturing");
    btn.textContent = hotkeys[id] ? fmtHotkey(hotkeys[id]) : "–";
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
