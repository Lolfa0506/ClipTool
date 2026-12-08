// ClipTool UI. Talks to the Rust side through Tauri commands and events.
const T = window.__TAURI__;
// (Also used in CSS url('…'): an apostrophe in a file name must not end it.)
const fileUrl = (p) => T.core.convertFileSrc(p).replace(/'/g, "%27");
const $ = (s) => document.querySelector(s);
const $$ = (s) => [...document.querySelectorAll(s)];

const state = { info: null, cfg: null, clips: [], view: "clips", current: null, selected: null, saving: false, lang: "de",
  checked: new Set(), favOnly: false, sort: "new" };

// ------------------------------------------------- what the page is needed for
// While the window is closed the page may be thrown away, which gives its memory back (it is made again when the window
// opens). Here it says when that must not happen: something runs whose result it shows, or only it knows something.
/** Commands whose result the page still needs. */
const LONG = new Set(["make_montage", "upload_prepare", "export_clip", "share_discord", "render_edit", "trim_clip", "share_link",
  "make_recap", "make_bestof", "archive_now", "cleanup_now", "delete_clips", "rename_clip", "clip_action", "check_update",
  "preview_monitor", "store_music", "store_watermark", "store_sticker", "store_sound", "find_highlights", "download_subtitle_model",
  "auto_subtitles", "apply_settings", "save_montage_options", "set_favorite", "set_tags", "phone_share"]);
const busy = { jobs: 0, told: false, timer: 0 };
const unsavedFx = () => fx.list.length > 0 || !!fx.audio;
const unsavedSettings = () => !$("#apply").disabled;
const pageBusy = () => busy.jobs > 0 || unsavedFx() || unsavedSettings() || crop.on || waiting.length > 0 || (!!closeModal && !closeModal.passive);
const tellBusy = oneAtATime(async () => {
  const is = pageBusy();
  if (is === busy.told) return;
  busy.told = is;
  if (!is && document.hidden) savePage();
  await T.core.invoke("page_busy", { busy: is }).catch(() => {});
});
/** Something that counts has changed. (The end is not told at once: often the next step follows right away.) */
function noteBusy() {
  clearTimeout(busy.timer);
  if (pageBusy()) { if (!busy.told) tellBusy(); }
  else if (busy.told) busy.timer = setTimeout(tellBusy, 300);
}
/** The page is needed until `work` is done. */
async function holdPage(work) {
  busy.jobs++;
  noteBusy();
  try { return await work(); }
  finally { busy.jobs--; noteBusy(); }
}
async function invoke(cmd, args, options) {
  const call = () => T.core.invoke(cmd, args, options);
  return LONG.has(cmd) ? holdPage(call) : call();
}

// ---------------------------------------------------------------- language
// Texts of the interface. The Rust side (tray, notifications, errors) has its own table in i18n.rs.
const STR = {
  de: {
    nav_clips: "Clips", nav_settings: "Einstellungen",
    st_running: "Aufnahme läuft", st_starting: "Startet …", st_error: "Fehler", st_off: "Aufnahme aus",
    st_hint_off: "Starte die Aufnahme, damit {hk} Clips speichern kann.",
    st_hint_off_nokey: "Starte die Aufnahme, damit du Clips speichern kannst.",
    st_hint_auto: "Startet von selbst, sobald ein Spiel läuft.",
    btn_save: "Clip speichern", btn_saving: "Speichere …", btn_start: "Aufnahme starten", btn_stop: "Stoppen",
    chip_secs: "letzte {s} s", clips_count: "{n} Clips · {size}", clips_count_one: "1 Clip · {size}",
    search: "Suchen", all_games: "Alle Spiele", other_game: "Sonstige", open_folder: "Clip-Ordner öffnen",
    empty_title: "Noch keine Clips",
    empty_hint: "Starte ein Spiel und drück {hk}, um die letzten {s} Sekunden zu speichern.",
    empty_hint_nokey: "Starte ein Spiel und klick auf „Clip speichern“, um die letzten {s} Sekunden zu speichern.",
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
    s_theme: "Farbschema", theme_system: "Wie Windows", theme_dark: "Dunkel", theme_light: "Hell", theme_oled: "OLED", theme_nord: "Nord",
    g_design: "Design", s_accent: "Akzentfarbe", h_accent: "Farbe von Knöpfen, Reglern und Markierungen",
    accent_theme: "Wie das Farbschema", accent_custom: "Eigene Farbe wählen",
    s_bg: "Hintergrundbild", h_bg: "Ein eigenes Bild hinter ClipTool, z. B. ein Screenshot aus deinem Lieblingsspiel (PNG, JPG, WebP, GIF oder BMP)",
    bg_pick: "Bild wählen …", bg_change: "Anderes Bild …", bg_remove: "Entfernen", bg_none: "Kein Bild", bg_invalid: "Dieses Bild lässt sich nicht öffnen.", bg_too_big: "Das Bild ist zu groß (höchstens 40 MB).", file_too_big: "Die Datei ist zu groß (höchstens {mb} MB).",
    s_bg_dim: "Bild abschwächen", h_bg_dim: "Je mehr, desto ruhiger und besser lesbar", s_bg_blur: "Unschärfe", h_bg_blur: "Weichzeichnen, damit Text darauf klar bleibt",
    s_lang: "Sprache", lang_auto: "Wie Windows",
    s_autogame: "Spiele automatisch erkennen", h_autogame: "Aufnahme startet mit dem Spiel und stoppt, wenn es beendet wird",
    s_start: "Beim Öffnen aufnehmen", h_start: "Aufnahme startet direkt mit ClipTool",
    s_sound: "Ton beim Clippen", h_sound: "ClipTool-Ton, sobald der Clip gespeichert ist. Ein tiefer Ton heißt: hat nicht geklappt", sound_test: "Anhören",
    s_autostart: "Mit Windows starten", h_autostart: "Startet unsichtbar im Infobereich",
    s_hotkey: "Hotkey", h_hotkey: "Speichert die letzten Sekunden", hotkey_press: "Taste drücken … (Rücktaste: keine)",
    s_clip_len: "Clip-Länge", s_buffer: "Buffer", h_buffer: "Wie weit zurück aufgenommen wird",
    s_folder: "Speicherort",
    s_monitor: "Monitor", mon_auto: "Automatisch – Monitor des Spiels", mon_label: "Monitor {n} · {w}×{h}", mon_primary: " · Haupt",
    preview: "Vorschau",
    s_fps: "Bildrate", s_format: "Format",
    codec_h264: "H.264 – läuft überall", codec_hevc: "HEVC – kleinere Dateien", codec_av1: "AV1 – am kleinsten",
    s_encoder: "Encoder", enc_auto: "Automatisch", enc_cpu: "Prozessor (langsam)",
    s_quality: "Qualität", q_vhigh: "Sehr hoch", q_high: "Hoch", q_mid: "Mittel", q_low: "Niedrig",
    s_bitrate: "Max. Bitrate", bitrate_auto: "Automatisch", h_bitrate_auto: "Passt sich an Bildrate und Auflösung an", h_bitrate: "Obergrenze bei viel Bewegung, höchstens 400 Mbit/s",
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
    mic_ask_title: "Mikrofon noch nicht erlaubt", mic_denied_title: "Mikrofon gesperrt",
    mic_ask_text: "Windows muss ClipTool das Mikrofon erst erlauben. Bis dahin fehlt deine Stimme in den Clips.",
    mic_denied_text: "Windows lässt ClipTool nicht ans Mikrofon. Erlaube es in den Windows-Einstellungen unter Datenschutz und Sicherheit > Mikrofon.",
    mic_allow: "Erlauben", mic_settings: "Windows-Einstellungen öffnen",
    mic_asked: "Windows fragt jetzt nach dem Mikrofon. Kommt keine Frage, öffnen sich gleich die Windows-Einstellungen – dort ClipTool einschalten.",
    border_title: "Gelber Rand um das Spiel",
    border_ask_text: "Windows zeigt beim Aufnehmen einen gelben Rand um das Spiel, bis du ClipTool erlaubst, ohne Rand aufzunehmen.",
    border_denied_text: "Windows zeigt beim Aufnehmen einen gelben Rand um das Spiel. Erlaube ClipTool in den Windows-Einstellungen, ohne Rand aufzunehmen.",
    border_asked: "Windows fragt jetzt, ob ClipTool ohne Rand aufnehmen darf. Kommt keine Frage, öffnen sich gleich die Windows-Einstellungen – dort ClipTool einschalten.",
    upd_confirm_title: "Update auf Version {v}", upd_later: "Später", upd_whats_new: "Neu",
    upd_confirm_body: "Eine neue Version von ClipTool ist da. Jetzt installieren? ClipTool startet danach neu.",
    upd_recording_warn: "Die laufende Aufnahme wird dafür beendet.",
  },
  en: {
    nav_clips: "Clips", nav_settings: "Settings",
    st_running: "Recording", st_starting: "Starting …", st_error: "Error", st_off: "Recording off",
    st_hint_off: "Start recording so {hk} can save clips.",
    st_hint_off_nokey: "Start recording so you can save clips.",
    st_hint_auto: "Starts on its own when a game runs.",
    btn_save: "Save clip", btn_saving: "Saving …", btn_start: "Start recording", btn_stop: "Stop",
    chip_secs: "last {s} s", clips_count: "{n} clips · {size}", clips_count_one: "1 clip · {size}",
    search: "Search", all_games: "All games", other_game: "Other", open_folder: "Open clip folder",
    empty_title: "No clips yet",
    empty_hint: "Start a game and press {hk} to save the last {s} seconds.",
    empty_hint_nokey: "Start a game and click “Save clip” to save the last {s} seconds.",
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
    s_theme: "Color scheme", theme_system: "Match Windows", theme_dark: "Dark", theme_light: "Light", theme_oled: "OLED", theme_nord: "Nord",
    g_design: "Design", s_accent: "Accent color", h_accent: "Color of buttons, sliders and highlights",
    accent_theme: "Like the color scheme", accent_custom: "Pick your own color",
    s_bg: "Background picture", h_bg: "A picture of your own behind ClipTool, a screenshot of your favourite game, say (PNG, JPG, WebP, GIF or BMP)",
    bg_pick: "Choose picture …", bg_change: "Other picture …", bg_remove: "Remove", bg_none: "No picture", bg_invalid: "That picture cannot be opened.", bg_too_big: "The picture is too big (40 MB at most).", file_too_big: "The file is too big ({mb} MB at most).",
    s_bg_dim: "Fade picture", h_bg_dim: "The more, the calmer and easier to read", s_bg_blur: "Blur", h_bg_blur: "Softens the picture so text on it stays clear",
    s_lang: "Language", lang_auto: "Match Windows",
    s_autogame: "Detect games automatically", h_autogame: "Recording starts with the game and stops when it closes",
    s_start: "Record when the app opens", h_start: "Recording starts together with ClipTool",
    s_sound: "Sound when clipping", h_sound: "ClipTool's sound as soon as the clip is saved. A low one means it did not work", sound_test: "Listen",
    s_autostart: "Start with Windows", h_autostart: "Starts hidden in the notification area",
    s_hotkey: "Hotkey", h_hotkey: "Saves the last seconds", hotkey_press: "Press a key … (Backspace: none)",
    s_clip_len: "Clip length", s_buffer: "Buffer", h_buffer: "How far back the recording reaches",
    s_folder: "Save to",
    s_monitor: "Monitor", mon_auto: "Automatic – the game's monitor", mon_label: "Monitor {n} · {w}×{h}", mon_primary: " · main",
    preview: "Preview",
    s_fps: "Frame rate", s_format: "Format",
    codec_h264: "H.264 – plays everywhere", codec_hevc: "HEVC – smaller files", codec_av1: "AV1 – smallest",
    s_encoder: "Encoder", enc_auto: "Automatic", enc_cpu: "Processor (slow)",
    s_quality: "Quality", q_vhigh: "Very high", q_high: "High", q_mid: "Medium", q_low: "Low",
    s_bitrate: "Max. bitrate", bitrate_auto: "Automatic", h_bitrate_auto: "Follows frame rate and resolution", h_bitrate: "Upper limit for fast motion, 400 Mbit/s at most",
    s_mouse: "Record mouse cursor",
    s_game: "Game sound", h_game: "Everything you hear", s_out: "Output device", s_vol: "Volume",
    s_mic: "Microphone", s_mic_dev: "Microphone device",
    dev_default: "Windows default", dev_missing: "{d} (not found)",
    s_debug: "Logs", logs: "Open", version: "Version {v}",
    upd_available: "Version <b>{v}</b> is available", upd_now: "Update now",
    upd_loading: "Downloading update … {p} %", upd_installing: "Installing update …",
    g_updates: "Updates", s_upd_check: "Check for updates automatically", h_upd_check: "At start and every 6 hours",
    upd_check_now: "Check now", upd_checking: "Checking …", upd_none: "Latest version", upd_found: "Found version {v}",
    mic_ask_title: "Microphone not allowed yet", mic_denied_title: "Microphone blocked",
    mic_ask_text: "Windows has to allow the microphone for ClipTool first. Until then your voice is missing from the clips.",
    mic_denied_text: "Windows does not let ClipTool use the microphone. Allow it in the Windows settings under Privacy & security > Microphone.",
    mic_allow: "Allow", mic_settings: "Open Windows settings",
    mic_asked: "Windows asks for the microphone now. If no question comes, the Windows settings open in a moment – switch ClipTool on there.",
    border_title: "Yellow border around the game",
    border_ask_text: "Windows shows a yellow border around the game while ClipTool records, until you allow ClipTool to record without it.",
    border_denied_text: "Windows shows a yellow border around the game while ClipTool records. Allow ClipTool to record without it in the Windows settings.",
    border_asked: "Windows asks now whether ClipTool may record without the border. If no question comes, the Windows settings open in a moment – switch ClipTool on there.",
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
  st_blocked: "Aufnahme gesperrt", st_blocked_hint: "{game} sperrt gerade jede Aufnahme (Anti-Cheat). Spiel ganz beenden und neu starten.",
  s_notices: "Windows-Hinweise", h_notices: "Meldungen unten rechts, wenn das Fenster nicht vorne ist. Manche PCs spielen dabei einen Ton. Gespeicherte Clips meldet Windows nur, wenn der Hinweis im Spiel aus ist",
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
  st_blocked: "Recording blocked", st_blocked_hint: "{game} blocks every recording right now (anti-cheat). Quit the game and start it again.",
  s_notices: "Windows notices", h_notices: "Messages bottom right while the window is not in front. Some PCs play a sound with them. Saved clips are only reported by Windows if the in-game notice is off",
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

// Texts added in 2.7.
Object.assign(STR.de, {
  nav_stats: "Statistik", h_autostart_store: "Store-Version: in den Windows-Einstellungen unter Apps → Autostart einschalten",
  s_hotkey_marker: "Marker", h_hotkey_marker: "Merkt sich die Stelle während der Aufnahme; im Player mit M hinspringen",
  marker_tip: "Marker bei {t} – klicken zum Hinspringen",
  hl_btn: "Highlights", hl_tip: "Laute Momente finden und als Ausschnitt vorschlagen",
  hl_busy: "Suche laute Momente …", hl_none: "Keine lauten Momente gefunden",
  hl_found: "{n} laute Momente gefunden", hl_found_one: "1 lauter Moment gefunden",
  hl_item: "{a} – {b} · {db} dB lauter", hl_pick_hint: "Bereich gewählt – „Zuschnitt speichern“ macht einen Clip daraus",
  mix_btn: "Ton", mix_tip: "Spiel und Stimme getrennt lauter oder leiser machen", mix_title: "Ton anpassen",
  mix_game: "Spiel", mix_mic: "Stimme (Mikrofon)", mix_hint: "Wird beim Speichern angewendet; die Vorschau spielt den Ton noch unverändert.",
  mix_unavailable: "Nur bei Clips mit getrennten Tonspuren (Einstellungen → Audio → Getrennte Tonspuren)",
  mix_label: "Ton: Spiel {g} % · Stimme {m} %",
  as_btn: "Auto-Untertitel", as_tip: "Erkennt, was gesagt wird, und fügt es als Untertitel ein",
  as_model_title: "Spracherkennung laden",
  as_model_body: "Für automatische Untertitel lädt ClipTool einmal ein Sprachmodell (148 MB). Die Erkennung läuft danach komplett auf deinem PC.",
  as_model_ok: "Laden (148 MB)", as_loading: "Lade Sprachmodell … {p} %", as_working: "Erkenne Sprache …",
  as_done: "{n} Untertitel eingefügt", as_done_one: "1 Untertitel eingefügt", as_none: "Keine Sprache erkannt",
  as_lang_de: "Gesprochen auf Deutsch", as_lang_en: "Gesprochen auf Englisch", as_lang_auto: "Sprache selbst erkennen",
  g_watermark: "Wasserzeichen", s_watermark: "Wasserzeichen auf Exporten",
  h_watermark: "Zuschnitte, Hochformat, Discord, GIF, Montagen und bearbeitete Clips – die Original-Clips bleiben, wie sie sind",
  s_wm_kind: "Art", wm_text: "Text", wm_image: "Bild", s_wm_text: "Text", wm_text_ph: "z. B. dein Name",
  s_wm_image: "Bild", h_wm_image: "PNG mit durchsichtigem Hintergrund sieht am besten aus", wm_pick: "Bild wählen …", wm_none: "Noch kein Bild",
  s_wm_pos: "Position", pos_tl: "Oben links", pos_tr: "Oben rechts", pos_bl: "Unten links", pos_br: "Unten rechts",
  g_montage: "Montagen & Best-of", s_transition: "Übergang",
  tr_fade: "Überblenden", tr_fadewhite: "Weiß-Blitz", tr_zoomin: "Zoom", tr_slideleft: "Schieben", tr_circleopen: "Kreis",
  tr_mix: "Abwechselnd", tr_cut: "Harter Schnitt",
  s_music: "Musik", h_music: "Läuft unter Montagen und Best-of und wird bei lauten Spielmomenten kurz leiser",
  music_none: "Keine Musik", music_pick: "Musik wählen …", music_remove: "Musik entfernen",
  s_music_vol: "Musik-Lautstärke", s_game_vol: "Spielton unter der Musik",
  montage_title: "Montage erstellen", montage_ok: "Erstellen", montage_clips: "{n} Clips in Aufnahme-Reihenfolge",
  upload_busy: "Lade Datei …",
  st_clips: "Clips", st_minutes: "{m} Min. Aufnahmen", st_week: "Diese Woche",
  st_delta_up: "{n} mehr als letzte Woche", st_delta_down: "{n} weniger als letzte Woche", st_delta_same: "so viele wie letzte Woche",
  st_kills: "Aces & 4Ks", st_kills_sub: "3K: {k3} · Knife: {kn}", st_storage: "Speicher", st_storage_sub: "Screenshots: {s} · Favoriten: {f}",
  st_weeks: "Clips pro Woche", st_weeks_sub: "Die letzten 8 Wochen", st_week_label: "KW {w}", st_bar: "KW {w}: {n} Clips",
  st_games: "Nach Spiel", st_best: "Bester Clip des Monats", st_best_none: "Noch kein Favorit oder Auto-Clip in diesem Monat.",
  st_empty: "Noch keine Clips. Die Statistik füllt sich, sobald du Clips speicherst.",
  st_play: "Abspielen", st_n_clips: "{n} Clips", st_n_clip: "1 Clip", st_score: "{s} Punkte", st_updated: "Stand: {t}",
});
Object.assign(STR.en, {
  nav_stats: "Statistics", h_autostart_store: "Store version: turn it on in Windows settings under Apps → Startup",
  s_hotkey_marker: "Marker", h_hotkey_marker: "Marks the moment while recording; press M in the player to jump there",
  marker_tip: "Marker at {t} – click to jump there",
  hl_btn: "Highlights", hl_tip: "Find loud moments and suggest them as clips",
  hl_busy: "Looking for loud moments …", hl_none: "No loud moments found",
  hl_found: "{n} loud moments found", hl_found_one: "1 loud moment found",
  hl_item: "{a} – {b} · {db} dB louder", hl_pick_hint: "Range selected – “Save trim” turns it into a clip",
  mix_btn: "Sound", mix_tip: "Make game and voice louder or quieter on their own", mix_title: "Adjust sound",
  mix_game: "Game", mix_mic: "Voice (microphone)", mix_hint: "Applied when saving; the preview still plays the original sound.",
  mix_unavailable: "Only for clips with separate audio tracks (Settings → Audio → Separate audio tracks)",
  mix_label: "Sound: game {g} % · voice {m} %",
  as_btn: "Auto subtitles", as_tip: "Recognises what is said and adds it as subtitles",
  as_model_title: "Download speech recognition",
  as_model_body: "For automatic subtitles ClipTool downloads a speech model once (148 MB). After that, recognition runs entirely on your PC.",
  as_model_ok: "Download (148 MB)", as_loading: "Downloading speech model … {p} %", as_working: "Recognising speech …",
  as_done: "{n} subtitles added", as_done_one: "1 subtitle added", as_none: "No speech found",
  as_lang_de: "Spoken in German", as_lang_en: "Spoken in English", as_lang_auto: "Detect the language",
  g_watermark: "Watermark", s_watermark: "Watermark on exports",
  h_watermark: "Trims, vertical, Discord, GIF, montages and edited clips – the original clips stay as they are",
  s_wm_kind: "Type", wm_text: "Text", wm_image: "Picture", s_wm_text: "Text", wm_text_ph: "e.g. your name",
  s_wm_image: "Picture", h_wm_image: "A PNG with a transparent background looks best", wm_pick: "Choose picture …", wm_none: "No picture yet",
  s_wm_pos: "Position", pos_tl: "Top left", pos_tr: "Top right", pos_bl: "Bottom left", pos_br: "Bottom right",
  g_montage: "Montages & best-of", s_transition: "Transition",
  tr_fade: "Cross-fade", tr_fadewhite: "White flash", tr_zoomin: "Zoom", tr_slideleft: "Slide", tr_circleopen: "Circle",
  tr_mix: "Alternating", tr_cut: "Hard cut",
  s_music: "Music", h_music: "Plays under montages and best-ofs and dips briefly at loud game moments",
  music_none: "No music", music_pick: "Choose music …", music_remove: "Remove music",
  s_music_vol: "Music volume", s_game_vol: "Game sound under the music",
  montage_title: "Create montage", montage_ok: "Create", montage_clips: "{n} clips in recording order",
  upload_busy: "Loading file …",
  st_clips: "Clips", st_minutes: "{m} min of recordings", st_week: "This week",
  st_delta_up: "{n} more than last week", st_delta_down: "{n} fewer than last week", st_delta_same: "same as last week",
  st_kills: "Aces & 4Ks", st_kills_sub: "3K: {k3} · knife: {kn}", st_storage: "Storage", st_storage_sub: "Screenshots: {s} · favorites: {f}",
  st_weeks: "Clips per week", st_weeks_sub: "The last 8 weeks", st_week_label: "W{w}", st_bar: "Week {w}: {n} clips",
  st_games: "By game", st_best: "Best clip this month", st_best_none: "No favorite or auto clip this month yet.",
  st_empty: "No clips yet. The statistics fill up as soon as you save clips.",
  st_play: "Play", st_n_clips: "{n} clips", st_n_clip: "1 clip", st_score: "{s} points", st_updated: "As of {t}",
});

/** Text for `key` in the current language, `{name}` placeholders filled from `vars`. */
function t(key, vars = {}) {
  let s = (STR[state.lang] || STR.de)[key] ?? STR.de[key] ?? key;
  // (As a function: "$&", "$'" and the like in a file name or an error stay as they are.)
  for (const [k, v] of Object.entries(vars)) s = s.replaceAll(`{${k}}`, () => String(v));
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
  dark: { bg: "#141418", panel: "#0b0b0e", accent: "#ff5266" },
  light: { bg: "#ffffff", panel: "#eeeef2", accent: "#e83a52" },
  oled: { bg: "#060607", panel: "#000000", accent: "#ff5266" },
  nord: { bg: "#272c36", panel: "#1d2129", accent: "#88c0d0" },
};
const systemDark = matchMedia("(prefers-color-scheme: dark)");
function applyTheme(name) {
  const resolved = name === "system" ? (systemDark.matches ? "dark" : "light") : (THEMES[name] ? name : "dark");
  const root = document.documentElement;
  if (root.dataset.theme === resolved) return;
  root.dataset.theme = resolved;
  try { localStorage.setItem("theme", resolved); } catch {} // theme.js uses it at the next start
}
systemDark.addEventListener("change", () => state.info && applyTheme(state.info.theme));

/** Accent colors to pick from (the first one is that of the dark themes). */
const ACCENTS = ["#ff5266", "#ff7a1a", "#ffc53d", "#3ccf91", "#2dd4bf", "#4c8dff", "#8b5cf6", "#ec4899"];
/** The design that is saved (see applyDesign in theme.js), or null before the settings are known. */
function savedDesign() {
  const c = state.cfg, file = state.info && state.info.background_file;
  if (!c) return null;
  return { accent: c.accent_color || "", bg: c.background && file ? fileUrl(file) : "", dim: c.background_dim ?? 55, blur: c.background_blur ?? 0 };
}
let designStored = "";
/** Show the saved design (unless one is previewed in the settings); theme.js shows it at the next start before the first picture. */
function showSavedDesign() {
  if (state.previewDesign) return;
  const d = savedDesign();
  if (!d) return;
  applyDesign(d);
  const key = JSON.stringify(d);
  if (key !== designStored) {
    designStored = key;
    try { localStorage.setItem("design", key); } catch {}
  }
}

// ------------------------------------------------------------------ helpers
const fmtTime = (s) => { s = Math.max(0, Math.floor(s || 0)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`; };
// Non-breaking spaces keep "Alt + F8" on one line.
const NUMPAD_NAMES = { numadd: "Num +", numsub: "Num −", nummul: "Num *", numdiv: "Num /", numdec: "Num ,", numenter: "Num Enter" };
const fmtKey = (p) => NUMPAD_NAMES[p] || (/^num\d$/.test(p) ? `Num ${p.slice(3)}` : p.length > 1 ? p[0].toUpperCase() + p.slice(1) : p.toUpperCase());
const fmtHotkey = (hk) => hk.split("+").map(fmtKey).join("\u00a0+\u00a0");
const fmtSize = (b) => (b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : b >= 1e6 ? `${Math.round(b / 1e6)} MB` : `${Math.round(b / 1e3)} KB`);
const locale = () => (state.lang === "en" ? "en-GB" : "de-DE");
/** Formatters take long to make: one of each kind and language is enough. */
const FORMATS = {
  time: (l) => new Intl.DateTimeFormat(l, { hour: "2-digit", minute: "2-digit" }),
  day: (l) => new Intl.DateTimeFormat(l, { day: "numeric", month: "short", year: "numeric" }),
  month: (l) => new Intl.DateTimeFormat(l, { month: "long", year: "numeric" }),
  number: (l) => new Intl.NumberFormat(l),
  db: (l) => new Intl.NumberFormat(l, { minimumFractionDigits: 1, maximumFractionDigits: 1 }),
  names: () => new Intl.Collator(),
};
const formats = {};
const format = (kind) => (formats[kind + locale()] ??= FORMATS[kind](locale()));
function niceDate(unix) {
  const d = new Date(unix * 1000), now = new Date();
  const hm = format("time").format(d);
  const day = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  // (Rounded: the day the clocks change has 23 or 25 hours.)
  const diff = Math.round((day(now) - day(d)) / 86400000);
  if (diff === 0) return t("today", { t: hm });
  if (diff === 1) return t("yesterday", { t: hm });
  return `${format("day").format(d)}, ${hm}`;
}
/** Write only what differs: every write makes the browser lay out and paint that part again. */
const setText = (el, text) => { if (el.textContent !== text) el.textContent = text; };
const setTitle = (el, text) => { if (el.title !== text) el.title = text; };
const setHtml = (el, html) => { if (el.lastHtml !== html) { el.lastHtml = html; el.innerHTML = html; } };
const setWidth = (el, width) => { if (el.style.width !== width) el.style.width = width; };
/** Runs `fn` one call at a time. Calls that come while it runs share one more run right after it. */
function oneAtATime(fn) {
  let run = null, next = null;
  const start = () => {
    if (!run) return (run = Promise.resolve().then(fn).finally(() => (run = null)));
    return (next ??= run.catch(() => {}).then(() => { next = null; return start(); }));
  };
  return start;
}
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const gameName = (g) => g || t("other_game");
const clipTitle = (c) => (c.game ? c.title : c.title || t("other_game"));
/** Highest bitrate to choose (config::MAX_MBPS in Rust). */
const MAX_MBPS = 400;
/** Same formula as display::auto_bitrate in Rust. */
function autoBitrate(fps, w, h) {
  const px = (Math.max(1, w) * Math.max(1, h)) / (1920 * 1080);
  const mbit = 40 * Math.pow(Math.max(1, fps) / 60, 0.8) * Math.pow(px, 0.75);
  return Math.min(200, Math.max(10, Math.round(mbit / 5) * 5));
}

let toastTimer = 0;
const underWay = []; // texts of what is under way (see `working`), the newest last
/** Short message at the bottom, `action`: [label, function] of a button in it. */
function toast(text, { error = false, action = null } = {}) {
  showToast(text, error ? "error" : "", action);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { toastTimer = 0; showWorking(); }, action ? 8000 : error ? 5000 : 2600);
}
/** Something is under way: `text` is there until `end()`, also again after a short message in between. */
function working(text) {
  const job = { text };
  underWay.push(job);
  clearTimeout(toastTimer);
  toastTimer = 0;
  showWorking();
  return {
    set(s) { job.text = s; showWorking(); },
    end() { if (underWay.includes(job)) underWay.splice(underWay.indexOf(job), 1); showWorking(); },
  };
}
function showWorking() {
  if (toastTimer) return; // a short message has its time first
  const job = underWay.at(-1);
  if (job) showToast(job.text, "working"); else $("#toast").classList.add("hidden");
}
function showToast(text, kind, action = null) {
  const el = $("#toast");
  if (action || el.firstElementChild) el.replaceChildren(text); else setText(el, text);
  if (action) {
    const b = document.createElement("button");
    b.textContent = action[0];
    b.onclick = () => {
      if (closeModal) return; // the dialog first
      clearTimeout(toastTimer);
      toastTimer = 0;
      showWorking();
      action[1]();
    };
    el.append(b);
  }
  el.classList.toggle("working", kind === "working");
  el.classList.toggle("error", kind === "error");
  el.classList.remove("hidden");
}

/** Closes the open dialog (null: none is open). `closeModal.passive`: the page may be thrown away while it is open. */
let closeModal = null;
const waiting = []; // dialogs that wait for the open one to end: the user may be typing in it
/** A dialog. `calm`: it opens by itself, for so many ms keys do nothing (they were meant for something else). */
function modal(options) {
  return new Promise((resolve) => {
    if (closeModal) waiting.push([options, resolve]); else openModal(options, resolve);
    noteBusy();
  });
}
function openModal({ title, body = "", input = null, ok = t("ok"), cancel = t("cancel"), focus = null, calm = 0, passive = false }, resolve) {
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
  const okBtn = $("#modal-ok"), cancelBtn = $("#modal-cancel"), opened = performance.now();
  okBtn.textContent = ok || "";
  okBtn.classList.toggle("hidden", ok === null); // dialogs that act on a click inside (sticker picker)
  cancelBtn.textContent = cancel || "";
  cancelBtn.classList.toggle("hidden", cancel === null);
  $("#modal").classList.remove("hidden");
  (field || (ok === null || focus === "cancel" ? cancelBtn : okBtn)).focus();
  if (field) field.select();
  const done = (v) => {
    $("#modal").classList.add("hidden");
    okBtn.onclick = cancelBtn.onclick = null;
    closeModal = null;
    document.removeEventListener("keydown", key, true);
    resolve(v);
    const next = waiting.shift();
    if (next) openModal({ ...next[0], calm: 800 }, next[1]);
    else setTimeout(() => closeModal || [$("#modal-title"), b].forEach((el) => el.replaceChildren()), 300); // (it fades out with its content)
    noteBusy();
  };
  const key = (e) => {
    if (performance.now() - opened < calm) { e.stopImmediatePropagation(); return e.preventDefault(); }
    if (e.key === "Escape") { e.stopPropagation(); done(null); }
    if (e.key !== "Enter" || e.target.closest("#modal button")) return; // (a button with the focus does what it says)
    // In a text box Enter makes a new line; Ctrl+Enter confirms.
    if (e.target.tagName !== "TEXTAREA" || e.ctrlKey) { e.stopPropagation(); e.preventDefault(); done(field ? field.value : true); }
  };
  document.addEventListener("keydown", key, true);
  closeModal = Object.assign(done, { passive });
  okBtn.onclick = () => done(field ? field.value : true);
  cancelBtn.onclick = () => done(null);
}

/** Errors become a dialog. `job`: what is shown as under way (see `working`) and is over then. */
async function run(cmd, args, job = null) {
  try { return await invoke(cmd, args); }
  catch (e) {
    if (job) job.end();
    await modal({ title: t("error"), body: String(e), cancel: null });
    throw e;
  }
}

// -------------------------------------------------------------- navigation
function go(view) {
  cancelCapture();
  if (state.view === "clips" && view !== "clips") grid.at = grid.back || gridAnchor();
  if (view !== "player") { releaseVideo(); exitCrop(); resetFx(); }
  // A field of the page being left keeps the keyboard otherwise (player shortcuts would not work).
  if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur();
  stopHover();
  $("#menu").classList.add("hidden"); // (its entries are meant for what was there)
  state.view = view;
  if (view !== "player") $("#view-player").classList.remove("fly");
  $$(".view").forEach((v) => v.classList.toggle("active", v.id === `view-${view}`));
  $$(".nav").forEach((n) => n.classList.toggle("active", n.dataset.view === (view === "player" ? "clips" : view)));
  if (view === "clips") { showGridBack(); loadClips(); }
  if (view === "stats") loadStats();
  if (view === "settings") refreshSettings();
}
/** Effects that are not saved yet may be lost (asks if there are any). */
const mayDropFx = async () => !unsavedFx() || !!(await modal({ title: t("fx_discard_title"), body: t("fx_discard_body"), ok: t("fx_discard_ok") }));
/** Leave the player, but ask first if there are effects that are not saved yet. */
async function leavePlayerTo(view) {
  if (state.view === "player" && !(await mayDropFx())) return;
  go(view);
}
/** Where the user is (see `showResult`). */
const place = () => (state.view === "player" ? `player|${state.current}` : state.view);
/** A job that began at `from` has made the clip `path`. It opens if the user is still there and loses nothing, otherwise
 *  the message offers it. `saved`: the effects in the editor are the ones that were saved. */
async function showResult(path, from, text, saved = () => false) {
  await loadClips();
  const edited = (unsavedFx() && !saved()) || (state.view === "settings" && unsavedSettings());
  const free = place() === from && !edited && !crop.on && !closeModal && !capture;
  toast(text, free ? {} : { action: [t("view"), async () => { if (await mayDropFx()) openClip(path); }] });
  if (free) openClip(path);
}
$$(".nav").forEach((n) => (n.onclick = () => leavePlayerTo(n.dataset.view)));

// ---------------------------------------------------------------- sidebar
function renderStatus() {
  const i = state.info;
  if (!i) return;
  const titles = { running: t("st_running"), starting: t("st_starting"), error: t("st_error") };
  const dot = $("#dot"), detail = $("#status-detail");
  if (dot.className !== `dot ${i.state}`) dot.className = `dot ${i.state}`;
  const blocked = i.blocked && i.state === "running";
  setText($("#status-title"), blocked ? t("st_blocked") : titles[i.state] || t("st_off"));
  detail.classList.toggle("error", i.state === "error" || blocked);
  if (blocked) setHtml(detail, esc(t("st_blocked_hint", { game: i.game || "" })));
  else if (i.state === "running") {
    const msg = esc(i.message + (i.hdr ? " · HDR" : ""));
    setHtml(detail, i.game ? `<b>${esc(i.game)}</b><span>${msg}</span>` : `<span>${msg}</span>`);
  } else if (i.state === "stopped") {
    setHtml(detail, esc(state.cfg && state.cfg.auto_game ? t("st_hint_auto")
      : i.hotkey ? t("st_hint_off", { hk: fmtHotkey(i.hotkey) }) : t("st_hint_off_nokey")));
  } else setHtml(detail, esc(i.message));
  setTitle(detail, i.state === "running" ? i.message : "");

  const running = i.state === "running", active = running || i.state === "starting";
  const main = $("#main-btn");
  setText(main, running ? (state.saving ? t("btn_saving") : t("btn_save")) : t("btn_start"));
  main.disabled = i.state === "starting" || state.saving;
  $("#stop-btn").classList.toggle("hidden", !active);
  $("#buffer").classList.toggle("hidden", !running);
  setWidth($("#buffer-fill"), `${(100 * i.buffered) / Math.max(1, i.buffer_total)}%`);
  // (No key for clips: Backspace in its field takes it away. Then only the button saves them.)
  setText($("#hotkey-chip"), i.hotkey ? fmtHotkey(i.hotkey) : "");
  $("#hotkey-chip").classList.toggle("hidden", !i.hotkey);
  setText($("#hotkey-error"), i.hotkey_error || "");
  setTitle($("#hotkey-error"), i.hotkey_error || "");
  setTitle($("#hotkey-chip"), i.hotkey ? `${fmtHotkey(i.hotkey)} · ${t("chip_secs", { s: i.clip_seconds })}` : "");
  setTitle($("#buffer"), i.buffer_ram ? t("buffer_ram_tip", { mb: fmtInt(i.buffer_mb) }) : "");
  renderEmpty();
  renderUpdate();
  renderMic();
  renderBorder();
  renderQuick();
}

/** Sidebar box for a newer release: "Update now", then download progress. */
function renderUpdate() {
  const i = state.info, box = $("#update-box");
  box.classList.toggle("hidden", !(i && i.update));
  if (!i || !i.update) {
    state.updatePct = null; // (withdrawn meanwhile: one found later starts without a stuck bar)
    return;
  }
  const busy = i.updating || state.updatePct != null;
  const pct = state.updatePct ?? 0;
  setHtml($("#update-text"), busy
    ? esc(pct >= 100 ? t("upd_installing") : t("upd_loading", { p: pct }))
    : t("upd_available", { v: esc(i.update.version) }));
  $("#update-bar").classList.toggle("hidden", !busy);
  setWidth($("#update-fill"), `${pct}%`);
  const btn = $("#update-btn");
  btn.classList.toggle("hidden", busy);
  setText(btn, t("upd_now"));
  setTitle(btn, i.update.page);
}
$("#update-btn").onclick = () => confirmUpdate();

/** Windows does not let ClipTool use the microphone ("ask": the Store version, Windows has not asked yet), and the
 *  microphone is on: say so, with the way to allow it. */
function micBlocked() {
  const i = state.info, c = state.cfg;
  return !!(i && c && i.mic_access && i.mic_access !== "allowed" && c.mic) && i.mic_access;
}
function renderMic() {
  const a = micBlocked();
  $("#mic-box").classList.toggle("hidden", !a);
  if (!a) return;
  setHtml($("#mic-text"), `<b>${esc(t(a === "ask" ? "mic_ask_title" : "mic_denied_title"))}</b><br>${esc(t(a === "ask" ? "mic_ask_text" : "mic_denied_text"))}`);
  $("#mic-ask").classList.toggle("hidden", a !== "ask");
}
$("#mic-ask").onclick = () => invoke("clip_action", { action: "mic_ask", path: "" }).then(() => toast(t("mic_asked")));
$("#mic-settings").onclick = () => invoke("clip_action", { action: "mic_settings", path: "" });

/** Windows draws a yellow border around a game's window while ClipTool records it, until ClipTool may switch it
 *  off ("ask": the Store version, Windows has not asked yet). Only a recording of the window has it. One notice
 *  at a time (two do not fit a small window): the microphone comes first. */
function borderShown() {
  const i = state.info, c = state.cfg;
  return !!(i && c && i.border_access && i.border_access !== "allowed" && c.capture_window && !micBlocked()) && i.border_access;
}
function renderBorder() {
  const a = borderShown();
  $("#border-box").classList.toggle("hidden", !a);
  if (!a) return;
  setHtml($("#border-text"), `<b>${esc(t("border_title"))}</b><br>${esc(t(a === "ask" ? "border_ask_text" : "border_denied_text"))}`);
  $("#border-ask").classList.toggle("hidden", a !== "ask");
}
$("#border-ask").onclick = () => invoke("clip_action", { action: "border_ask", path: "" }).then(() => toast(t("border_asked")));
$("#border-settings").onclick = () => invoke("clip_action", { action: "border_settings", path: "" });

/** "What's new" lines ("- ...") from the release notes. */
function releaseLines(notes) {
  const out = [];
  for (const line of (notes || "").split(/\r?\n/)) {
    if (/^\s*[-*]\s+/.test(line)) out.push(line.replace(/^\s*[-*]\s+/, "").replace(/\*\*/g, ""));
    else if (out.length && /^\s*(#|\*\*)/.test(line)) break; // end of the first list
  }
  return out.slice(0, 8);
}

/** Ask before installing. Nothing is installed without this OK. `calm`: see `modal`. */
async function confirmUpdate(calm = 0) {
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
  const ok = await modal({ title: t("upd_confirm_title", { v: u.version }), body, ok: t("upd_now"), cancel: t("upd_later"), focus: "cancel", calm, passive: true });
  if (!ok) {
    state.promptedFor = u.version;
    try { localStorage.setItem("update-later", u.version); } catch {} // the page of the next opening does not ask again
    return;
  }
  state.updatePct = 0;
  renderUpdate();
  invoke("install_update");
}

/** Open the dialog once per new version, as soon as the window shows it. */
function maybePromptUpdate() {
  const u = state.info && state.info.update;
  if (!u || state.promptedFor === u.version || document.hidden) return;
  // Not while the user is in the middle of something (or the page is not complete yet): try again later.
  if (!state.ready || closeModal || capture || state.view === "player" || unsavedSettings()) return;
  state.promptedFor = u.version;
  confirmUpdate(800);
}

const refreshInfo = oneAtATime(async () => {
  state.info = await invoke("get_info");
  // While a theme is only previewed in the settings, keep showing the preview.
  applyTheme(state.previewTheme || state.info.theme);
  showSavedDesign();
  if (state.info.lang !== state.lang) {
    state.lang = state.info.lang;
    applyStaticTexts();
  }
  renderStatus();
  maybePromptUpdate();
});
setInterval(() => { if (!document.hidden) { refreshInfo(); watchFrames(); } }, 1000);

/** Once a second: do frames come when asked for? If they take far too long twice in a row, with the window in front, the
 *  page is woken (see wake_page in main.rs), at most three times without success. Asking alone already keeps it from happening. */
const frames = { asked: 0, late: 0, woken: -1e9, tries: 0 };
function watchFrames() {
  const judge = (late) => {
    if (!document.hasFocus()) return;
    if (!late) return void Object.assign(frames, { late: 0, tries: 0 });
    frames.late++;
    if (frames.late < 2 || frames.tries >= 3 || performance.now() - frames.woken < 30000) return;
    Object.assign(frames, { late: 0, tries: frames.tries + 1, woken: performance.now() });
    invoke("wake_page").catch(() => {});
    setTimeout(restIfHidden, 2000);
  };
  if (frames.asked) return judge(true); // still none
  const at = (frames.asked = performance.now());
  // Two frames: at one frame a second the first may come right away, the second cannot.
  requestAnimationFrame(() => requestAnimationFrame(() => {
    if (frames.asked !== at) return; // from before the window was hidden or left
    frames.asked = 0;
    judge(performance.now() - at > 600);
  }));
}

// While the window is minimized or in the notification area nobody sees the page: it rests (see page_active in main.rs).
const restIfHidden = () => {
  if (!document.hidden) return;
  savePage();
  stopHover();
  parkVideo();
  tellBusy();
};
document.addEventListener("visibilitychange", () => {
  cancelCapture();
  Object.assign(frames, { asked: 0, late: 0 });
  if (performance.now() - frames.woken < 1500) return pumpMeta(), wake(); // only the page being woken: a clip plays on
  if (document.hidden) restIfHidden();
  else {
    // The list first: the clip in the player may be gone meanwhile (deleted in Explorer, say; see followFile).
    if (state.view === "clips" || state.view === "player") loadClips().catch(() => {}).finally(unparkVideo);
    else unparkVideo();
    refreshInfo();
    pumpMeta();
    wake();
    noteBusy();
  }
});
addEventListener("pagehide", () => savePage());
// Another window (a game, say) is in front: no previews, no animations.
const markFocus = () => {
  const away = !document.hasFocus();
  document.documentElement.classList.toggle("away", away);
  Object.assign(frames, { asked: 0, late: 0 });
  if (away) stopHover();
};
addEventListener("focus", markFocus);
addEventListener("blur", markFocus);
// Back from another window: files may have been deleted or renamed there (in Explorer, say). (Not before the first list.)
addEventListener("focus", () => state.loaded && (state.view === "clips" || state.view === "player") && loadClips().catch(() => {}));
addEventListener("blur", () => cancelCapture());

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
T.event.listen("update-failed", (e) => { state.updatePct = null; renderUpdate(); toast(t("upd_failed", { e: e.payload }), { error: true }); });
T.event.listen("update-done", () => { state.updatePct = null; renderUpdate(); toast(t("upd_ready")); });
T.event.listen("clip-saved", (e) => {
  state.saving = false;
  renderStatus();
  if (e.payload.path) {
    state.selected = e.payload.path;
    if (document.hidden) savePage(); // (the list comes as soon as the page is seen again)
    else if (state.view === "clips") loadClips();
  }
});

// ------------------------------------------------------------------ clips
const metaQueue = new Map(); // path -> size: clips without a thumbnail or length yet
const metaFailed = new Map(); // "path|size" -> when: files that could not be read (yet) are not tried again at once
const metaRunning = new Set(); // paths being read right now
function queueMeta(clip) {
  if (metaRunning.has(clip.path)) return;
  if (performance.now() - (metaFailed.get(`${clip.path}|${clip.size}`) ?? -1e9) < 60000) return;
  metaQueue.set(clip.path, clip.size);
  pumpMeta();
}
function pumpMeta() {
  while (metaRunning.size < 3 && metaQueue.size && !document.hidden) { // (nobody looks, and a game may be running)
    const [path, size] = metaQueue.entries().next().value;
    metaQueue.delete(path);
    metaRunning.add(path);
    invoke("clip_meta", { path })
      .then((m) => {
        const c = state.clips.find((x) => x.path === path);
        if (!c) return;
        c.thumb = m.thumb;
        c.duration = m.duration;
        if (needsMeta(c)) metaFailed.set(`${path}|${size}`, performance.now());
        if (cards.has(path)) clipCard(c);
      })
      .catch(() => {
        metaFailed.set(`${path}|${size}`, performance.now());
        const c = state.clips.find((x) => x.path === path);
        if (c && cards.has(path)) clipCard(c);
      })
      .finally(() => { metaRunning.delete(path); pumpMeta(); });
  }
}
const needsMeta = (c) => !c.thumb || (c.kind !== "image" && !c.duration);

/** The tiles by path. A tile is made once and then only changed where its clip changed. */
const cards = new Map();
const CARD = `<div class="thumb"><img class="pic" alt="" loading="lazy" decoding="async" draggable="false"><span class="dur"></span><span class="badge"></span></div>
  <button class="fav"><i></i></button><span class="check"><i>&#xE73E;</i></span>
  <div class="title"></div><div class="meta"><span class="sub"></span><span class="tags"></span></div>`;
function clipCard(c) {
  let el = cards.get(c.path);
  if (!el) {
    el = document.createElement("div");
    el.className = "clip";
    el.dataset.path = c.path;
    el.innerHTML = CARD;
    cards.set(c.path, el);
  }
  // A screenshot that could not be made smaller is shown as it is.
  const pict = c.thumb || (c.kind === "image" && metaFailed.has(`${c.path}|${c.size}`) ? c.path : null);
  const key = JSON.stringify([c.file, c.title, c.game, c.date, c.size, pict, c.duration, c.favorite, c.tags, state.lang, new Date().toDateString()]);
  if (el.key !== key) {
    el.key = key;
    const part = (s) => el.querySelector(s), image = c.kind === "image";
    setTitle(el, c.file);
    const pic = part(".pic"), src = pict ? fileUrl(pict) : "";
    if ((pic.getAttribute("src") || "") !== src) {
      pic.classList.remove("in");
      if (src) pic.src = src; else pic.removeAttribute("src");
    }
    setText(part(".dur"), c.duration ? fmtTime(c.duration) : "");
    setText(part(".badge"), image ? t("screenshot") : "");
    const fav = part(".fav");
    fav.classList.toggle("on", !!c.favorite);
    setTitle(fav, t(c.favorite ? "fav_remove" : "fav_add"));
    setText(fav.firstChild, c.favorite ? "\uE735" : "\uE734");
    setText(part(".title"), clipTitle(c));
    setText(part(".sub"), `${niceDate(c.date)} · ${fmtSize(c.size)}`);
    setHtml(part(".tags"), (c.tags || []).map((x) => `<span class="tag">${esc(x)}</span>`).join(""));
  }
  el.classList.toggle("selected", state.selected === c.path);
  el.classList.toggle("checked", state.checked.has(c.path));
  return el;
}

const gridEl = $("#grid");
/** Where the grid is scrolled to: the first tile in sight and how far it is from the top. */
function gridAnchor() {
  if (!grid.scrolled) return null; // (without asking for sizes: that would lay out the whole page at once)
  const top = gridEl.getBoundingClientRect().top;
  const el = gridEl.scrollTop > 0 && [...gridEl.querySelectorAll(".clip")].find((x) => x.getBoundingClientRect().bottom > top);
  return el ? { path: el.dataset.path, dy: Math.round(el.getBoundingClientRect().top - top) } : null;
}
/** The list is shown (again): a new page still has to scroll to where the last one was. */
function showGridBack() {
  if (grid.later && grid.back && grid.rest.length) { grid.later = false; renderGrid(); }
  grid.later = false;
  restoreScroll();
}
/** A new page: scroll to where the last one was. (Tiles have their real height only once they were drawn: it looks again.) */
function restoreScroll(again = 3) {
  if (!grid.back || grid.later || state.view !== "clips") return;
  const el = cards.get(grid.back.path);
  if (el && el.isConnected) gridEl.scrollTop += el.getBoundingClientRect().top - gridEl.getBoundingClientRect().top - grid.back.dy;
  if (el && again) requestAnimationFrame(() => restoreScroll(again - 1)); else grid.back = null;
}
gridEl.addEventListener("click", (e) => {
  const el = e.target.closest(".clip");
  if (!el) return;
  const c = findClip(el.dataset.path);
  if (e.target.closest(".fav")) return toggleFavorite(c);
  if (e.target.closest(".check") || e.ctrlKey || e.shiftKey || choosing()) return toggleCheck(c, e.shiftKey);
  openItem(c, el);
});
gridEl.addEventListener("contextmenu", (e) => {
  const el = e.target.closest(".clip");
  if (!el) return;
  e.preventDefault();
  select(el.dataset.path);
  clipMenu(e.clientX, e.clientY, el.dataset.path);
});
// Pictures fade in when they are ready; one that is gone is made again.
gridEl.addEventListener("load", (e) => e.target.classList.contains("pic") && e.target.classList.add("in"), true);
gridEl.addEventListener("error", (e) => {
  const el = e.target.classList.contains("pic") && e.target.closest(".clip");
  if (!el || (el.lost = (el.lost || 0) + 1) > 2) return;
  el.key = "";
  e.target.removeAttribute("src");
  queueMeta(findClip(el.dataset.path));
}, true);

/** Files this page deletes or renames right now: no preview of them (it would keep them open), and the player does not take
 *  them for gone (see leaveGone). */
const changing = new Set();
// Hover preview: the clip plays muted in its tile.
const hover = { el: null, timer: 0 };
gridEl.addEventListener("pointerover", (e) => {
  const el = e.target.closest(".clip");
  if (el === hover.el) return;
  stopHover();
  if (!el || !document.hasFocus() || findClip(el.dataset.path).kind === "image" || changing.has(el.dataset.path)) return;
  if (el.unreadable && el.unreadable === clipUrl(el.dataset.path)) return; // (tried already)
  hover.el = el;
  hover.timer = setTimeout(() => {
    const v = document.createElement("video"), url = clipUrl(el.dataset.path);
    v.muted = true; v.loop = true; v.playsInline = true; v.disablePictureInPicture = true;
    v.onplaying = () => v.classList.add("in"); // the picture stays until the first frame is there
    // Not there any more (deleted in Explorer, say) or broken: the list is read again, which takes away the tile of a file
    // that is gone. Not again for this file (one that was replaced has another address).
    v.onerror = () => {
      if (!v.getAttribute("src")) return; // (let go of, see stopHover)
      el.unreadable = url;
      stopHover();
      loadClips().catch(() => {});
    };
    v.src = url;
    el.querySelector(".thumb").append(v);
    v.play().catch(() => {});
  }, 300);
});
gridEl.addEventListener("pointerleave", () => stopHover());

/** Stop hover previews (they keep the file open, which blocks rename and delete). */
function stopHover() {
  clearTimeout(hover.timer);
  hover.el = null;
  gridEl.querySelectorAll(".thumb video").forEach((v) => { v.pause(); v.removeAttribute("src"); v.load(); v.remove(); });
}

/** Address of a clip's file. (A file that was replaced keeps its name: the size makes sure nothing old is shown.) */
const clipUrl = (path) => `${fileUrl(path)}?v=${findClip(path).size || 0}`;
const findClip = (path) => state.clips.find((c) => c.path === path) || { path, favorite: false, tags: [], kind: "video" };

async function toggleFavorite(c) {
  c.favorite = !c.favorite;
  if (cards.has(c.path)) clipCard(c);
  if (state.view === "player" && state.current === c.path) markFavButton();
  if (state.favOnly) renderGrid();
  await invoke("set_favorite", { path: c.path, on: c.favorite });
  state.clipsSeen = null; // (the list as it was read no longer says what is shown: the next one counts)
  // (A list that was being read meanwhile may have put the star back: read it again.)
  loadClips().catch(() => {});
}

/** Tiles are being chosen: the button in the head was pressed, or one is ticked. */
const choosing = () => state.selecting || state.checked.size > 0;

/** Ticks a tile or takes its tick away. `range` (Shift): every tile from the one clicked last to this one, in the order
 *  they are shown, gets the same. */
function toggleCheck(c, range = false) {
  const on = !state.checked.has(c.path), order = state.shownList || [];
  const a = range && state.lastCheck ? order.indexOf(state.lastCheck) : -1, b = order.indexOf(c.path);
  const paths = a >= 0 && b >= 0 ? order.slice(Math.min(a, b), Math.max(a, b) + 1) : [c.path];
  paths.forEach((p) => (on ? state.checked.add(p) : state.checked.delete(p)));
  state.lastCheck = c.path;
  for (const p of paths) if (cards.has(p)) cards.get(p).classList.toggle("checked", on);
  renderSelectBar();
}

/** Ticks every tile that is shown (search and filters), or takes the ticks of all of them away. */
function checkAll(on) {
  (state.shownList || []).forEach((p) => (on ? state.checked.add(p) : state.checked.delete(p)));
  state.selecting = true;
  markTiles();
  renderSelectBar();
}

function renderSelectBar() {
  const n = state.checked.size, on = choosing(), shown = state.shownList || [];
  if (!on) state.lastCheck = null; // (Shift goes from a tile that can be seen ticked)
  $("#select-bar").classList.toggle("hidden", !on);
  gridEl.classList.toggle("selecting", on);
  $("#select-mode").classList.toggle("on", on);
  setText($("#select-count"), t("selected", { n }));
  const videos = state.clips.filter((c) => state.checked.has(c.path) && c.kind !== "image").length;
  $("#sel-montage").disabled = videos < 2;
  $("#sel-send").disabled = $("#sel-delete").disabled = n === 0;
  const all = shown.length > 0 && shown.every((p) => state.checked.has(p));
  setText($("#sel-all span"), t(all ? "select_none" : "select_all"));
  $("#sel-all").classList.toggle("hidden", !shown.length);
}

function openItem(c, el = null) {
  if (c.kind === "image") return viewImage(c);
  openClip(c.path, el);
}

function viewImage(c) {
  const box = document.createElement("div");
  box.className = "viewer";
  const img = document.createElement("img");
  img.src = fileUrl(c.path);
  box.append(img);
  modal({ title: clipTitle(c), body: box, ok: t("close"), cancel: null, passive: true });
}

function select(path) {
  state.selected = path;
  markTiles();
}
/** Which tiles are selected and checked. */
function markTiles() {
  for (const [p, el] of cards) {
    el.classList.toggle("selected", p === state.selected);
    el.classList.toggle("checked", state.checked.has(p));
  }
}

const loadClips = oneAtATime(async () => {
  const list = await invoke("list_clips");
  const seen = JSON.stringify([list, state.lang, new Date().toDateString()]);
  const same = seen === state.clipsSeen;
  state.clipsSeen = seen;
  if (!same) {
    state.clips = list;
    const exists = new Set(list.map((c) => c.path));
    [...state.checked].forEach((p) => exists.has(p) || state.checked.delete(p));
    for (const p of [...cards.keys()]) if (!exists.has(p)) cards.delete(p);
    const games = {};
    list.forEach((c) => (games[c.game] = (games[c.game] || 0) + 1));
    const gf = $("#game-filter"), chosen = gf.options.length ? gf.value : state.wantGame ?? "*"; // (empty at first, and "" is a group)
    // "*" = all games; "" is the "other" group (clips not named Game_date_time).
    setHtml(gf, `<option value="*">${esc(t("all_games"))}</option>` +
      Object.keys(games).sort((a, b) => format("names").compare(gameName(a), gameName(b)))
        .map((g) => `<option value="${esc(g)}">${esc(gameName(g))} (${games[g]})</option>`).join(""));
    gf.value = chosen in games ? chosen : "*";
    setHtml($("#sort"), ["new", "old", "size", "length", "game"].map((k) => `<option value="${k}">${esc(t("sort_" + k))}</option>`).join(""));
    $("#sort").value = state.sort;
    const total = list.reduce((s, c) => s + c.size, 0), n = list.length;
    setText($("#clips-count"), n ? t(n === 1 ? "clips_count_one" : "clips_count", { n: fmtInt(n), size: fmtSize(total) }) : "");
    state.loaded = true;
  }
  setTitle($("#clips-count"), state.info ? state.info.output_dir : "");
  if (same) { markTiles(); renderEmpty(); } else renderGrid();
  restoreScroll();
  renderSelectBar();
  state.clips.filter(needsMeta).forEach(queueMeta);
  if (state.view === "player") { drawClipInfo(); followFile(); }
});

/** Heading over a group of tiles: the last week or the month, or the game. */
function groupOf(c) {
  if (state.sort === "game") return gameName(c.game);
  const d = new Date(c.date * 1000), now = new Date();
  const days = Math.round((new Date(now.getFullYear(), now.getMonth(), now.getDate()) - new Date(d.getFullYear(), d.getMonth(), d.getDate())) / 86400000);
  if (days < 7) return t("day_week");
  return format("month").format(d);
}

/** Put exactly `want` into `box`, moving as little as possible. */
function arrange(box, want) {
  const keep = new Set(want);
  for (const el of [...box.children]) if (!keep.has(el)) el.remove();
  let at = box.firstElementChild;
  for (const el of want) {
    if (el === at) at = at.nextElementSibling;
    else box.insertBefore(el, at);
  }
}

const dayHeads = new Map();
/** The grid: `rest` are the clips whose tiles still come (in idle time), `heads` with headings (`label`: the last one),
 *  `at` where it was scrolled to when the user left it, `back` where a new page scrolls to (`later`: something else is
 *  shown first), `scrolled` whether it ever was. */
const grid = { rest: [], idle: 0, heads: false, label: null, at: null, back: null, later: false, scrolled: false };
/** Tiles made at once: more than a window shows. */
const firstTiles = () => Math.max(60, Math.ceil((innerWidth * innerHeight) / (250 * 200)));
/** The tiles of `list`, with their headings. */
function tiles(list) {
  const out = [];
  for (const c of list) {
    const label = grid.heads ? groupOf(c) : null;
    if (label !== grid.label) {
      grid.label = label;
      let h = dayHeads.get(label);
      if (!h) {
        h = document.createElement("div");
        h.className = "day";
        h.textContent = label;
        dayHeads.set(label, h);
      }
      out.push(h);
    }
    out.push(clipCard(c));
  }
  return out;
}
function fillGrid(idle) {
  do gridEl.append(...tiles(grid.rest.splice(0, 20))); while (grid.rest.length && idle.timeRemaining() > 4);
  grid.idle = grid.rest.length ? requestIdleCallback(fillGrid) : 0;
}
function renderGrid() {
  const q = $("#search").value.trim().toLowerCase();
  const sorters = {
    new: (a, b) => b.date - a.date,
    old: (a, b) => a.date - b.date,
    size: (a, b) => b.size - a.size,
    length: (a, b) => (b.duration || 0) - (a.duration || 0),
    game: (a, b) => format("names").compare(gameName(a.game), gameName(b.game)) || b.date - a.date,
  };
  const gameVal = $("#game-filter").options.length ? $("#game-filter").value : "*";
  const shown = state.clips
    .filter((c) => (!q || `${clipTitle(c)} ${c.file} ${(c.tags || []).join(" ")}`.toLowerCase().includes(q))
      && (gameVal === "*" || c.game === gameVal) && (!state.favOnly || c.favorite))
    .sort(sorters[state.sort] || sorters.new);
  // Headings only where they help: several groups, and more tiles than fit on a screen or so.
  grid.heads = ["new", "old", "game"].includes(state.sort) && shown.length > 12;
  grid.label = null;
  // At once only as many tiles as a window shows, as many as are there already or as far as it was scrolled.
  const far = grid.back && !grid.later ? shown.findIndex((c) => c.path === grid.back.path) : -1;
  const first = Math.max(far + 1 + firstTiles(), gridEl.childElementCount);
  const want = tiles(shown.slice(0, first));
  if (hover.el && !want.includes(hover.el)) stopHover();
  arrange(gridEl, want);
  cancelIdleCallback(grid.idle);
  grid.rest = shown.slice(first);
  grid.idle = grid.rest.length ? requestIdleCallback(fillGrid) : 0;
  $("#fav-filter").classList.toggle("on", state.favOnly);
  setText($("#fav-filter i"), state.favOnly ? "\uE735" : "\uE734");
  state.shown = shown.length;
  state.shownList = shown.map((c) => c.path);
  // Only ticks that can be seen count: after another filter or search, "send" and "delete" must not take clips along
  // that are not shown.
  const seen = new Set(state.shownList), before = state.checked.size;
  [...state.checked].forEach((p) => seen.has(p) || state.checked.delete(p));
  if (state.checked.size !== before) markTiles();
  const none = state.clips.length === 0;
  if (none) state.selecting = false; // (nothing left to choose from)
  gridEl.classList.toggle("hidden", !shown.length);
  for (const id of ["#search-box", "#game-filter", "#sort", "#fav-filter", "#select-mode"]) $(id).classList.toggle("hidden", none);
  renderEmpty();
  renderSelectBar(); // ("select all" is about the tiles shown now)
}

/** What the page says when it has no tiles: no clips yet, or none that fit the search and filters. */
function renderEmpty() {
  const i = state.info, box = $("#empty"), none = state.clips.length === 0;
  box.classList.toggle("hidden", !state.loaded || state.shown > 0);
  if (!i || box.classList.contains("hidden")) return;
  setText($("#empty-title"), t(none ? "empty_title" : "nomatch_title"));
  setText($("#empty-hint"), !none ? t("nomatch_hint")
    : i.hotkey ? t("empty_hint", { hk: fmtHotkey(i.hotkey), s: i.clip_seconds }) : t("empty_hint_nokey", { s: i.clip_seconds }));
  setText($("#empty .empty-icon i"), none ? "\uE714" : "\uE721");
  $("#empty-reset").classList.toggle("hidden", none);
}
$("#empty-reset").onclick = () => {
  $("#search").value = "";
  $("#game-filter").value = "*";
  state.favOnly = false;
  renderGrid();
};
let searchFrame = 0;
$("#search").oninput = () => { // at most once per frame, however fast someone types
  cancelAnimationFrame(searchFrame);
  searchFrame = requestAnimationFrame(renderGrid);
};
$("#game-filter").onchange = renderGrid;
$("#sort").onchange = (e) => { state.sort = e.target.value; renderGrid(); };
$("#fav-filter").onclick = () => { state.favOnly = !state.favOnly; renderGrid(); };
$("#sel-clear").onclick = () => {
  state.checked.clear();
  state.selecting = false;
  state.lastCheck = null;
  markTiles();
  renderSelectBar();
};
/** The ticked clips are being sent or put together: the choice stays as it is until that is done. */
const selectBusy = () => $("#select-bar").classList.contains("busy");
$("#select-mode").onclick = () => {
  if (selectBusy()) return;
  if (choosing()) return $("#sel-clear").click();
  state.selecting = true;
  renderSelectBar();
};
$("#sel-all").onclick = () => checkAll(!(state.shownList || []).every((p) => state.checked.has(p)));
$("#sel-send").onclick = (e) => {
  e.stopPropagation(); // (the click would close the menu again)
  const chosen = chosenClips(), videos = chosen.some((c) => c.kind !== "image");
  if (!chosen.length) return;
  const webhook = state.cfg && state.cfg.discord_webhook, r = e.currentTarget.getBoundingClientRect();
  popMenu(r.left, r.top, [
    ["copy", "&#xE8C8;", t("menu_copy")],
    ...(videos ? [["discord", "&#xE724;", t("exp_discord")]] : []),
    ...(videos && webhook ? [["send", "&#xE725;", t("exp_send")]] : []),
    ...(videos ? [["share", "&#xE71B;", t("share_menu")]] : []),
    ["phone", "&#xE8EA;", t("phone_send")],
  ], sendChosen);
  const m = $("#menu");
  m.style.top = `${Math.max(8, r.top - m.offsetHeight - 6)}px`; // above the bar
};
$("#sel-delete").onclick = async () => {
  const paths = [...state.checked];
  if (!(await modal({ title: t("p_delete"), body: t("delete_many", { n: paths.length }), ok: t("delete_ok") }))) return;
  stopHover();
  paths.forEach((p) => changing.add(p)); // (until their tiles are gone)
  try {
    await invoke("delete_clips", { paths }).catch((e) => toast(String(e), { error: true }));
    paths.forEach((p) => state.checked.delete(p)); // (others may have been chosen meanwhile)
    markTiles();
    renderSelectBar();
    await loadClips().catch(() => {});
  } finally { paths.forEach((p) => changing.delete(p)); }
};
$("#sel-montage").onclick = async () => {
  const chosen = [...state.checked], paths = state.clips.filter((c) => state.checked.has(c.path) && c.kind !== "image")
    .sort((a, b) => a.date - b.date).map((c) => c.path); // oldest first = story order
  if (!(await montageDialog(paths.length))) return;
  const job = working(t("montage_busy")), from = place();
  $("#select-bar").classList.add("busy");
  const out = await run("make_montage", { paths }, job).catch(() => null);
  job.end();
  $("#select-bar").classList.remove("busy");
  if (!out) return;
  chosen.forEach((p) => state.checked.delete(p));
  await showResult(out, from, t("montage_done"));
};
$("#open-folder").onclick = () => invoke("clip_action", { action: "folder", path: "" });

/** The ticked clips, oldest first. */
const chosenClips = () => state.clips.filter((c) => state.checked.has(c.path)).sort((a, b) => a.date - b.date);

/** `act` of the menu "Send" with the ticked clips (the videos among them where only those fit). */
async function sendChosen(act) {
  stopHover();
  const all = chosenClips(), videos = all.filter((c) => c.kind !== "image").map((c) => c.path);
  if (act === "phone") return phoneShare(all.reverse().map((c) => c.path)); // newest first, as on the phone
  if (act === "copy") return copyFiles(all.map((c) => c.path), t(all.length === 1 ? "copied_one" : "copied_many", { n: all.length }));
  if (act === "discord") return forDiscord(videos);
  if (act === "send") return sendEach(videos);
  if (act === "share") return shareLinks(videos);
}

/** Files on the clipboard as Explorer puts them there; `done`: what the message then says. */
async function copyFiles(paths, done) {
  try {
    await invoke("copy_clips", { paths });
    toast(done);
  } catch (e) { toast(t("copy_failed", { e: String(e) }), { error: true }); }
}

/** `work(path, set)` for each of `paths`, one after the other, "text (i/n)" under way meanwhile (`set` changes the text).
 *  The results of those that worked; those that did not are listed in one dialog at the end. */
async function eachChosen(paths, text, work) {
  const job = working(text), bar = $("#select-bar"), done = [], failed = [];
  bar.classList.add("busy");
  try {
    for (const [i, p] of paths.entries()) {
      const set = (s) => job.set(`${s} (${i + 1}/${paths.length})`);
      set(text);
      try { done.push(await work(p, set)); } catch (e) { failed.push(`${p.split("\\").pop()}: ${e}`); }
    }
  } finally {
    job.end();
    bar.classList.remove("busy");
  }
  if (failed.length) {
    const box = document.createElement("div");
    for (const f of failed) {
      const line = document.createElement("p");
      line.textContent = f;
      box.append(line);
    }
    await modal({ title: t(failed.length === 1 ? "some_failed_one" : "some_failed", { n: failed.length, all: paths.length }), body: box, cancel: null });
  }
  return done;
}

/** Each clip below Discord's limit, then all of them on the clipboard. */
async function forDiscord(paths) {
  const outs = await eachChosen(paths, t("exporting"), (p) => invoke("export_clip", { path: p, kind: "discord", start: 0, end: 1e9, x: 0.5 }));
  if (!outs.length) return;
  loadClips();
  const key = outs.length > 10 ? "discord_ready_ten" : outs.length === 1 ? "discord_ready_one" : "discord_ready_many";
  await copyFiles(outs, t(key, { n: outs.length }));
}

/** Each clip to the Discord channel of the webhook. */
async function sendEach(paths) {
  const sent = await eachChosen(paths, t("sending"), (p) => invoke("share_discord", { path: p, start: 0, end: 1e9 }));
  if (sent.length) toast(t(sent.length === 1 ? "sent_one" : "sent_many", { n: sent.length }));
}

/** May clips be uploaded where the links lead? Asked once for each host. */
async function shareConsent(n = 1) {
  const host = (state.cfg && state.cfg.share_host) === "catbox" ? "catbox" : "litterbox";
  if (localStorage.getItem("share-ok") === host) return true;
  const many = n > 1, ok = await modal({ title: t(many ? "share_first_title_many" : "share_first_title", { n }), ok: t("share_first_ok"),
    body: t(many ? "share_first_body_many" : "share_first_body", { host: t(`host_${host}_short`) }) });
  if (ok) localStorage.setItem("share-ok", host);
  return !!ok;
}

/** A link for each clip, all of them on the clipboard at the end, one per line. */
async function shareLinks(paths) {
  if (!(await shareConsent(paths.length))) return;
  let set = null;
  const stop = await T.event.listen("share-progress", (e) =>
    set && set(e.payload < 0 ? t("share_preparing") : t("share_uploading", { p: e.payload })));
  let links;
  try {
    links = await eachChosen(paths, t("share_preparing"), (p, s) => {
      set = s;
      return invoke("share_link", { path: p, start: 0, end: 1e9 }).then((r) => (typeof r === "string" ? r : r.link));
    });
  } finally { stop(); }
  if (!links.length) return;
  const text = links.join("\r\n"), one = links.length === 1;
  // (Through ClipTool: after minutes of uploads its window is often in the background, where the page may not copy.)
  const copy = () => invoke("copy_text", { text }).then(() => true, () => navigator.clipboard.writeText(text).then(() => true, () => false));
  const copied = await copy();
  const body = copied ? (one ? "share_done_body" : "share_many_body") : one ? "share_nocopy_body" : "share_nocopy_body_many";
  const box = document.createElement("div");
  box.innerHTML = `<p>${esc(t(body, { n: links.length }))}</p><div class="share-urls"></div>
    <div class="share-actions"><button class="ghost sh-copy"><i>&#xE8C8;</i>${esc(t(copied ? "share_copy" : one ? "share_copy_first" : "share_copy_first_many"))}</button></div>`;
  for (const l of links) {
    const line = document.createElement("p");
    line.className = "share-url";
    line.textContent = l;
    box.querySelector(".share-urls").append(line);
  }
  box.querySelector(".sh-copy").onclick = () => copy()
    .then((ok) => (ok ? toast(t(one ? "share_copied" : "share_copied_many")) : toast(t("share_nocopy"), { error: true })));
  const title = copied ? (one ? "share_done_title" : "share_many_title") : one ? "share_nocopy_title" : "share_nocopy_title_many";
  await modal({ title: t(title), body: box, ok: t("done"), cancel: null });
}

let phoneOpen = false;
/** Share files with a phone in the home network: QR code dialog, sharing ends when it closes. */
async function phoneShare(paths) {
  if (phoneOpen) return; // a second one would end the first
  phoneOpen = true;
  try { await phoneDialog(paths); } finally { phoneOpen = false; }
}
async function phoneDialog(paths) {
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
  const job = working(t("up_preparing"));
  let out;
  try { out = await run("upload_prepare", { path, target, start, end, x }, job); }
  catch { return; }
  finally { job.end(); }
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
    ...(video ? [["share", "&#xE71B;", t("share_menu")]] : []),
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
gridEl.addEventListener("scroll", () => { grid.scrolled = true; $("#menu").classList.add("hidden"); }, { passive: true });
addEventListener("keydown", (e) => {
  const k = (e.key || "").toLowerCase(), ctrl = e.ctrlKey || e.metaKey;
  // The browser's own keys have no place here: reload, print, find bar, caret browsing.
  if (["f3", "f5", "f7"].includes(k) || (ctrl && ["r", "p", "f", "g", "j", "u", "s"].includes(k))) e.preventDefault();
  if (!$("#modal").classList.contains("hidden") || $(".hotkey-btn.capturing")) return;
  if (k === "escape" && !$("#menu").classList.contains("hidden")) {
    e.stopImmediatePropagation();
    return $("#menu").classList.add("hidden");
  }
  if (ctrl && k === "f") {
    const box = state.view === "settings" ? $("#set-search") : state.view === "clips" ? $("#search") : null;
    if (box) { box.focus(); box.select(); }
  }
  if (k === "escape" && e.target.matches("#search, #set-search")) {
    e.target.value = "";
    e.target.dispatchEvent(new Event("input"));
    e.target.blur();
  } else if (k === "escape" && state.view === "clips" && choosing() && !selectBusy()) $("#sel-clear").click();
  if (ctrl && k === "a" && state.view === "clips" && !e.target.matches("input, textarea, select") && state.shown) {
    e.preventDefault();
    if (!selectBusy()) checkAll(true);
  }
  // (Not while they are being sent: the clips under way would go to the recycle bin.)
  if (k === "delete" && state.view === "clips" && state.checked.size && e.target.tagName !== "INPUT" && !selectBusy()) $("#sel-delete").click();
}, true);
// (Text fields keep theirs: paste a webhook or stream key with the mouse.)
document.addEventListener("contextmenu", (e) => {
  if (!e.target.closest(".clip, textarea, input:not([type=range]):not([type=checkbox]):not([type=radio]):not([type=color]):not([type=file])")) e.preventDefault();
});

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
    renderGrid();
    await invoke("set_tags", { path, tags: c.tags });
    return loadClips(); // (the tags as they were stored)
  }
  if (act === "discord" || act === "vertical" || act === "gif") return exportClip(path, act);
  if (act === "send") return shareDiscord(path);
  if (act === "share") return shareLink(path);
  if (act === "phone") return phoneShare([path]);
  if (act === "rename") {
    const stem = name.replace(/\.(mp4|png)$/i, "");
    const v = await modal({ title: t("p_rename"), body: t("rename_body"), input: stem, ok: t("p_rename") });
    if (!v || v === stem) return;
    const from = place(), keep = inPlayer && keepEdit();
    if (keep) releaseVideo(); // (it keeps the file open, which blocks the change)
    changing.add(path);
    try {
      const np = await run("rename_clip", { path, name: v }).catch(() => null);
      if (keep && place() === from) openClip(np || path, null, keep);
      else if (np) { state.selected = np; await loadClips().catch(() => {}); }
    } finally { changing.delete(path); }
    return;
  }
  if (act === "delete") {
    const ok = await modal({ title: t("p_delete"), body: t("delete_body", { f: name }), ok: t("delete_ok") });
    if (!ok) return;
    const keep = inPlayer && keepEdit();
    if (keep) releaseVideo();
    changing.add(path);
    try {
      try { await run("clip_action", { action: "delete", path }); } catch {
        // Back to the clip (the player has let go of it), with the effects that were not saved yet.
        if (keep && state.view === "player" && state.current === path) openClip(path, null, keep);
        return;
      }
      // (It may have taken a while: the user can be in another clip by now.)
      if (inPlayer && state.view === "player" && state.current === path) go("clips"); else await loadClips().catch(() => {});
    } finally { changing.delete(path); }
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
  const [start, end] = exportRange(path), job = working(t("exporting")), from = place();
  let out, copied = null;
  try {
    out = await run("export_clip", { path, kind, start, end, x }, job);
    if (kind === "discord") copied = await invoke("clip_action", { action: "copy", path: out }).then(() => true, () => false);
  } catch { return; }
  finally { job.end(); }
  const file = out.split("\\").pop();
  if (kind === "vertical") return showResult(out, from, t("exported", { f: file }));
  if (kind === "gif") invoke("clip_action", { action: "reveal", path: out }).catch(() => {});
  if (copied === false) toast(t("discord_nocopy", { f: file }), { error: true });
  else toast(copied ? t("discord_ready") : t("exported", { f: file }));
  loadClips();
}

async function shareDiscord(path) {
  const [start, end] = exportRange(path), job = working(t("sending"));
  const ok = await run("share_discord", { path, start, end }, job).then(() => true, () => false);
  job.end();
  if (ok) toast(t("sent"));
}

// ------------------------------------------------------------------ 2.14
Object.assign(STR.de, {
  nomatch_title: "Nichts gefunden", nomatch_hint: "Kein Clip passt zu deiner Suche und den Filtern.", nomatch_reset: "Filter zurücksetzen",
  day_week: "Letzte 7 Tage",
  set_search: "Einstellung suchen", set_none: "Keine Einstellung gefunden.", tip_mute: "Ton aus / an",
  sec_general: "Allgemein", sec_capture: "Aufnahme", sec_auto: "Auto-Clips", sec_video: "Video", sec_audio: "Audio", sec_stream: "Live-Stream",
  sec_phone: "Handy", sec_share: "Teilen", sec_storage: "Speicher", sec_montage: "Montage",
});
Object.assign(STR.en, {
  nomatch_title: "Nothing found", nomatch_hint: "No clip matches your search and filters.", nomatch_reset: "Reset filters",
  day_week: "Last 7 days",
  set_search: "Find a setting", set_none: "No setting found.", tip_mute: "Mute / unmute",
  sec_general: "General", sec_capture: "Recording", sec_auto: "Auto clips", sec_video: "Video", sec_audio: "Audio", sec_stream: "Live stream",
  sec_phone: "Phone", sec_share: "Sharing", sec_storage: "Storage", sec_montage: "Montage",
});

// ----------------------------------------------------------------- player
const video = $("#video");
const tl = { a: 0, b: 0, dur: 0, drag: null, w: 0, playing: false, resume: null, size: null, retried: false };
const MIN_RANGE = 0.5;

/** Open a clip in the player; `from` is its tile, which grows into the player. `keep`: where it goes on (see `keepEdit`). */
function openClip(path, from = null, keep = null) {
  exitCrop();
  resetFx();
  const start = from && from.isConnected ? from.querySelector(".thumb").getBoundingClientRect() : null;
  state.current = path;
  state.selected = path;
  hl.list = [];
  fx.tracks = 0;
  Object.assign(tl, { a: 0, b: 0, dur: 0, drag: null, size: null, retried: false });
  invoke("audio_tracks", { path }).then((n) => { if (state.current === path) { fx.tracks = n; drawFx(); } }).catch(() => {});
  seek.keys = [];
  invoke("clip_keyframes", { path }).then((k) => { if (state.current === path) seek.keys = k; }).catch(() => {});
  loadPerf(path);
  go("player");
  const c = findClip(path);
  // The tile's picture stands there until the first frame is decoded: no black flash.
  if (c.thumb) video.poster = fileUrl(c.thumb); else video.removeAttribute("poster");
  clearTimeout(seek.rest);
  Object.assign(seek, { want: null, fast: false });
  tl.size = c.size ?? null;
  // (A montage can get ready while the window is closed or another one is in front: nothing plays then.)
  loadVideo({ pos: 0, a: 0, b: 0, ...keep, path, play: (!keep || keep.play) && document.hasFocus() });
  drawClipInfo();
  drawTimeline();
  drawMarks();
  if (keep && keep.list) {
    Object.assign(fx, { list: keep.list, audio: keep.audio });
    if (keep.on) openFx(); else drawFx();
  }
  if (start) flyIn(start);
  if (!state.clips.some((x) => x.path === path)) loadClips(); // just made (trim, export): fills in title and star
}

/** The video that is not loaded while nobody sees the page: { path, pos, a, b, play }. */
let parked = null;
/** Load the clip `at.path` and go on at `at.pos` with the selection `at.a` to `at.b`. */
function loadVideo(at) {
  if (document.hidden) { parked = { ...at, play: false }; return; }
  tl.resume = at;
  video.src = clipUrl(at.path) + (tl.retried ? "r" : "");
  video.volume = volume.level;
  if (at.play) video.play().catch(() => {});
  drawPlay();
}
/** Let go of the video. The rest of the player stays as it is. */
function unloadVideo() {
  clearTimeout(seek.rest);
  Object.assign(seek, { want: null, fast: false });
  Object.assign(tl, { drag: null, playing: false, resume: null });
  video.pause();
  video.removeAttribute("src");
  video.load();
}
/** What the player shows right now, for `loadVideo`. */
function videoAt() {
  if (parked) return parked;
  if (tl.resume) return tl.resume; // not loaded yet
  return { path: state.current, pos: now(), a: trimmed() ? tl.a : 0, b: trimmed() ? tl.b : 0, play: !video.paused };
}
/** The same with the effects that are not saved yet, for `openClip`. */
const keepEdit = () => ({ ...videoAt(), list: fx.list, audio: fx.audio, on: fx.on });
/** Nobody sees the page: the video is let go of and comes back, paused, as soon as the page is seen again. */
function parkVideo() {
  if (state.view !== "player" || parked || !video.getAttribute("src")) return;
  parked = { ...videoAt(), play: false };
  unloadVideo();
}
function unparkVideo() {
  const at = parked;
  parked = null;
  if (at && state.view === "player") loadVideo(at);
}
/** Load the file again and go on at the same place. */
function reloadVideo() {
  if (parked || !video.getAttribute("src")) return;
  const at = videoAt();
  unloadVideo();
  loadVideo(at);
}
/** The clip in the player was replaced on the disk (made smaller, say): show the new file. Gone: back to the list. (Only one
 *  that was in the list: one just made may not be there yet, its size is not known then.) */
function followFile() {
  const c = state.clips.find((x) => x.path === state.current);
  if (!c) { if (tl.size !== null) leaveGone(); return; }
  const replaced = tl.size !== null && tl.size !== c.size;
  tl.size = c.size;
  if (!replaced) return;
  tl.retried = false;
  reloadVideo();
}
/** The clip in the player is not on the disk any more (deleted in Explorer or on the phone, or by the cleanup): back to the
 *  list, with a message. Not while this page deletes or renames it itself: that knows where to go on. Looked at once more a
 *  moment later (a drive that was away for a moment, the archive swapping the file); with effects not saved yet only the
 *  message, once: they are not thrown away without asking. */
let goneCheck = false, goneTold = null;
function leaveGone() {
  const path = state.current;
  if (state.view !== "player" || changing.has(path) || goneCheck || goneTold === path) return;
  goneCheck = true;
  setTimeout(async () => {
    try {
      if (state.view !== "player" || state.current !== path || changing.has(path)) return;
      await loadClips().catch(() => {});
      if (state.view !== "player" || state.current !== path || changing.has(path) || state.clips.some((c) => c.path === path)) return;
      if (unsavedFx()) goneTold = path;
      else go("clips");
      toast(t("file_gone"), { error: true });
    } finally {
      goneCheck = false;
    }
  }, 1000);
}
/** The player cannot read its clip, also when tried again: is it gone? (The list is read again. A file that is there but
 *  cannot be played stays open.) */
const clipGone = () => loadClips().then(() => state.clips.some((c) => c.path === state.current) || leaveGone()).catch(() => {});

/** The player's picture starts at the tile `r` and grows to its place. */
function flyIn(r) {
  if (reducedMotion.matches) return;
  const wrap = $("#video-wrap"), to = wrap.getBoundingClientRect(), pic = contentRect();
  if (!to.width || !pic.dw) return;
  const k = r.width / pic.dw;
  const dx = r.left + r.width / 2 - (to.left + to.width / 2), dy = r.top + r.height / 2 - (to.top + to.height / 2);
  $("#view-player").classList.add("fly");
  wrap.animate([{ transform: `translate(${dx}px, ${dy}px) scale(${k})` }, { transform: "none" }],
    { duration: 260, easing: "cubic-bezier(.2, .8, .2, 1)" });
}

/** Title, date and star of the clip in the player. */
function drawClipInfo() {
  if (!state.current) return;
  const c = findClip(state.current), file = state.current.split("\\").pop();
  setText($("#player-title"), c.file ? clipTitle(c) : file.replace(/\.mp4$/i, ""));
  setTitle($("#player-title"), file);
  setText($("#player-sub"), c.file ? `${niceDate(c.date)} · ${fmtSize(c.size)}` : "");
  markFavButton();
}

function markFavButton() {
  const on = !!findClip(state.current).favorite;
  $("#fav-btn").classList.toggle("on", on);
  setText($("#fav-btn i"), on ? "\uE735" : "\uE734");
  setTitle($("#fav-btn"), t(on ? "fav_remove" : "fav_add"));
}

// --- volume (kept for the next start)
const volume = { level: 0.8, before: 0.8 };
function setVolume(v, save = true) {
  volume.level = Math.min(1, Math.max(0, v));
  if (volume.level > 0) volume.before = volume.level;
  video.volume = volume.level;
  $("#volume").value = Math.round(volume.level * 100);
  paintRange($("#volume"));
  setText($("#mute i"), volume.level === 0 ? "\uE74F" : volume.level < 0.34 ? "\uE993" : volume.level < 0.67 ? "\uE994" : "\uE995");
  if (save) try { localStorage.setItem("volume", String(volume.level)); } catch {}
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
    ["share", "&#xE71B;", t("share_menu")],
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
const fmtNum = (n) => format("number").format(Number(n));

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
  wake();
  layoutCrop();
  noteBusy();
}
function exitCrop() {
  crop.on = false;
  wake();
  noteBusy();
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
const fx = { on: false, list: [], textKey: "", stickerKey: "", zoomCss: "", audio: null, tracks: 0, lastNow: null, stickers: {}, drag: null, clear: false };
const FX_SIZE = { s: 0.045, m: 0.07, l: 0.1 };

function openFx() {
  fx.on = true;
  $("#fx-bar").classList.remove("hidden");
  $("#edit-btn").classList.add("on");
  drawTimeline();
  drawFx();
}
function closeFxBar() {
  fx.on = false;
  $("#fx-bar").classList.add("hidden");
  $("#edit-btn").classList.remove("on");
  exitCrop();
  drawTimeline();
  drawFx();
}
/** Forget all effects (new clip, or leaving the player). */
function resetFx() {
  fx.list = [];
  fx.audio = null;
  fx.clear = false;
  closeFxBar();
  video.playbackRate = 1;
  video.style.transform = "";
  fx.zoomCss = "";
  $("#fx-texts").replaceChildren();
  $("#fx-stickers").replaceChildren();
  fx.textKey = "";
  fx.stickerKey = "";
}
$("#edit-btn").onclick = () => (fx.on ? $("#fx-close").onclick() : openFx());
$("#fx-close").onclick = async () => {
  if (await mayDropFx()) resetFx();
};

/** Range for a new effect: the selection, or 3 s from the playhead. */
function fxRange() {
  if (trimmed()) return [tl.a, tl.b];
  const a = Math.max(0, Math.min(now(), tl.dur - 3));
  return [a, Math.min(tl.dur, a + 3)];
}
function addFx(e) {
  fx.list.push(e);
  if (trimmed()) setRange(0, tl.dur); // ready for the next range
  drawFx();
}
function fxLabel(e) {
  if (e.kind === "slow") return `${t(e.speed < 1 ? "fx_slow" : "fx_fast")} ${fmtNum(e.speed)}×${e.ramp ? ` · ${t("fx_ramp_short")}` : ""}`;
  if (e.kind === "zoom") return `${t("fx_zoom")} ${fmtNum(e.factor)}×`;
  if (e.kind === "reverse") return t("fx_reverse");
  if (e.kind === "sticker") return e.emoji || t("fx_sticker");
  if (e.kind === "sound") return soundName(e.sound);
  return e.text.split("\n")[0];
}
/** Start and end of an effect on the timeline (a sound shows as a short block from its start). */
function fxSpan(e) {
  if (e.kind === "sound") return [e.at, Math.min(tl.dur, e.at + Math.max(0.6, tl.dur * 0.07))];
  return [e.start, e.end];
}
/** Effect bars under the timeline (rows so that they never overlap) and the edit bar. */
function drawFx() {
  const lane = $("#fx-lane");
  lane.classList.toggle("hidden", !fx.list.length || !tl.dur);
  const rows = [];
  const items = fx.list.map((e, i) => ({ e, i, span: fxSpan(e) })).sort((a, b) => a.span[0] - b.span[0]);
  for (const it of items) {
    let r = rows.findIndex((end) => end <= it.span[0] + 1e-3);
    if (r < 0) { r = rows.length; rows.push(0); }
    rows[r] = it.span[1];
    it.row = r;
  }
  lane.style.height = `${rows.length * 22}px`;
  lane.replaceChildren(...items.map(({ e, i, row, span }) => {
    const b = document.createElement("button");
    b.className = `fx-item ${e.kind}`;
    Object.assign(b.style, { left: `${(100 * span[0]) / tl.dur}%`, width: `${(100 * (span[1] - span[0])) / tl.dur}%`, top: `${row * 22}px` });
    b.textContent = fxLabel(e);
    b.title = e.kind === "sound" ? `${fxLabel(e)} · ${fmtTime(e.at)}` : `${fxLabel(e)} · ${fmtTime(e.start)} – ${fmtTime(e.end)}`;
    b.onclick = (ev) => { ev.stopPropagation(); fxItemMenu(ev.clientX, ev.clientY, i); };
    return b;
  }));
  const n = fx.list.length;
  const parts = n ? [t(n === 1 ? "fx_count_one" : "fx_count", { n })] : [];
  if (fx.audio) parts.push(t(fx.tracks >= 4 ? "mix_label3" : "mix_label", { g: Math.round(fx.audio.game * 100), m: Math.round(fx.audio.mic * 100),
    v: Math.round((fx.audio.voice ?? 1) * 100) }));
  $("#fx-hint").textContent = parts.length ? parts.join(" · ") : t("fx_hint");
  $("#fx-hint").classList.toggle("plain", !parts.length);
  $("#fx-save").disabled = !(n || fx.audio) || $("#fx-save").dataset.busy === "1";
  const audioBtn = $("#fx-audio");
  audioBtn.disabled = fx.tracks < 3;
  audioBtn.title = fx.tracks < 3 ? t("mix_unavailable") : t("mix_tip");
  audioBtn.classList.toggle("on", !!fx.audio);
  $("#export").classList.toggle("hidden", fx.on); // the handles pick effect ranges while editing
  wake();
  noteBusy();
}
function fxItemMenu(x, y, i) {
  const e = fx.list[i];
  popMenu(x, y, [
    ["play", "&#xE768;", t("fx_play_here")],
    ...(e.kind === "text" ? [["edit", "&#xE8AC;", t("fx_edit_text")]] : []),
    ...(e.kind === "sound" ? [["hear", "&#xE8D6;", t("fx_hear")], ["vol-1.6", "&#xE995;", t("fx_louder")], ["vol-0.5", "&#xE993;", t("fx_quieter")]] : []),
    ...(e.kind === "sticker" ? [["size-0.15", "&#xE76E;", t("size_s")], ["size-0.25", "&#xE76E;", t("size_m")], ["size-0.4", "&#xE76E;", t("size_l")]] : []),
    ...(e.kind === "slow" ? [["ramp", "&#xE916;", t(e.ramp ? "fx_ramp_off" : "fx_ramp_on")]] : []),
    "-",
    ["remove", "&#xE74D;", t("fx_remove"), "danger"],
  ], async (a) => {
    if (a === "play") { seekTo(fxSpan(e)[0]); video.play().catch(() => {}); }
    if (a === "remove") { fx.list.splice(i, 1); drawFx(); }
    if (a === "hear") playSound(e.sound, e.volume);
    if (a.startsWith("vol-")) { e.volume = +a.slice(4); playSound(e.sound, e.volume); }
    if (a.startsWith("size-")) { e.size = +a.slice(5); fx.stickerKey = ""; wake(); }
    if (a === "ramp") { e.ramp = !e.ramp; drawFx(); }
    if (a === "edit") {
      const v = await textDialog(e);
      if (v) { Object.assign(e, v); drawFx(); }
    }
  });
}

$("#fx-slow").onclick = (ev) => {
  ev.stopPropagation();
  const r = ev.currentTarget.getBoundingClientRect(), range = fxRange();
  const item = (s, ramp = false) => [`${ramp ? "r" : ""}${s}`, s < 1 ? "&#xE916;" : "&#xEB9D;",
    `${t(s < 1 ? "fx_slow" : "fx_fast")} ${fmtNum(s)}×${ramp ? ` · ${t("fx_ramp")}` : ""}`];
  popMenu(r.left, r.bottom + 4, [item(0.25), item(0.5), item(0.75), "-", item(1.5), item(2), item(4), "-", item(0.5, true), item(0.25, true), item(2, true)],
    (a) => addFx({ kind: "slow", start: range[0], end: range[1], speed: parseFloat(a.replace("r", "")), ramp: a.startsWith("r") }));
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
/** Text of a file: UTF-8, or else what older Windows programs write. */
function decodeText(data) {
  try { return new TextDecoder("utf-8", { fatal: true }).decode(data); }
  catch { return new TextDecoder("windows-1252").decode(data); }
}
$("#fx-srt").onclick = () => $("#fx-srt-file").click();
$("#fx-srt-file").onchange = async (e) => {
  const file = e.target.files[0];
  e.target.value = "";
  if (!file) return;
  // (A subtitle file is small: anything this big was picked by mistake, and would be read whole.)
  if (file.size > 10e6) return toast(t("file_too_big", { mb: 10 }), { error: true });
  const subs = parseSrt(decodeText(await file.arrayBuffer())).filter((s) => s.start < tl.dur)
    .map((s) => ({ ...s, end: Math.min(s.end, tl.dur) }));
  if (!subs.length) return toast(t("fx_srt_none"));
  fx.list.push(...subs);
  drawFx();
  toast(t("fx_srt_loaded", { n: subs.length }));
};

$("#fx-save").onclick = async () => {
  if ((!fx.list.length && !fx.audio) || !state.current) return;
  const btn = $("#fx-save"), label = $("#fx-save span");
  btn.dataset.busy = "1";
  btn.disabled = true;
  label.textContent = t("exporting");
  video.pause();
  const job = working(t("exporting")), from = place(), edits = () => JSON.stringify([fx.list, fx.audio]), saved = edits();
  const out = await run("render_edit", { path: state.current, effects: fx.list, mix: fx.audio }, job).catch(() => null);
  job.end();
  btn.dataset.busy = "0";
  label.textContent = t("fx_save");
  drawFx();
  if (out) await showResult(out, from, t("exported", { f: out.split("\\").pop() }), () => edits() === saved);
};

/** Live preview: speed, zoom (same easing as the export) and texts at the current time. */
function fxPreview() {
  if (state.view !== "player" || !tl.dur) return;
  // Without effects there is nothing to show (after one round that clears what was shown before).
  if (!fx.list.length && fx.clear) return void (fx.lastNow = null);
  fx.clear = !fx.list.length;
  const now = video.currentTime;
  const rate = speedAt(now);
  if (video.playbackRate !== rate) {
    video.playbackRate = rate;
    video.preservesPitch = rate > 1; // like the export: slower sounds deeper, faster keeps the pitch
  }
  // Sound effects play when the playhead passes them.
  if (!video.paused && fx.lastNow != null && now > fx.lastNow && now - fx.lastNow < 0.5) {
    for (const e of fx.list) if (e.kind === "sound" && e.at > fx.lastNow && e.at <= now) playSound(e.sound, e.volume);
  }
  fx.lastNow = now;
  const rect = contentRect();
  drawStickers(now, rect);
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

/** One frame of the player: effects, playhead, time. While a clip plays there is one per picture of the video (not one
 *  per refresh of the monitor, which can be five times as many); otherwise only after something changed. */
let frame = 0, picture = 0;
function tick() {
  frame = 0;
  if (state.view !== "player") return;
  if (trimmed() && !video.paused && !tl.drag && video.currentTime >= tl.b) video.currentTime = tl.a; // loop inside the selection
  fxPreview();
  drawPos();
  if (!video.paused && !picture) picture = video.requestVideoFrameCallback(() => { picture = 0; tick(); });
}
function wake() {
  if (!frame && !document.hidden && state.view === "player") frame = requestAnimationFrame(tick);
}

video.preservesPitch = false; // slow motion sounds deeper, like the export (fxPreview switches it for faster)
function releaseVideo() {
  parked = null;
  tl.dur = 0;
  video.removeAttribute("poster");
  unloadVideo();
}
video.onloadedmetadata = () => {
  const { pos = 0, a = 0, b = 0 } = tl.resume || {};
  tl.resume = null;
  tl.dur = video.duration;
  const whole = Math.min(b, tl.dur) - a < MIN_RANGE;
  Object.assign(tl, { a: whole ? 0 : a, b: whole ? tl.dur : Math.min(b, tl.dur) });
  if (pos > 0) seekTo(pos);
  drawTimeline(); drawFx(); drawMarks(); drawPerf(); layoutCrop();
};
// A file that cannot be read (just being replaced, say) is tried once more; then it may be gone.
video.onerror = () => {
  if (!video.getAttribute("src")) return;
  if (tl.retried) {
    // There, but not to be played here: HEVC or AV1 without what Windows needs to decode them (an old PC, or the HEVC
    // extension missing). The player stayed black and said nothing. (3: cannot be decoded, 4: not supported; 4 is also
    // what a file that is gone gives.)
    const code = video.error && video.error.code, path = state.current;
    if (code !== 3 && code !== 4) return void clipGone();
    return void loadClips().then(() => {
      if (!state.clips.some((c) => c.path === path)) return leaveGone();
      if (state.current !== path) return;
      toast(t("cannot_play"), { error: true, action: [t("open_external"),
        () => invoke("clip_action", { action: "open", path }).catch((e) => toast(String(e), { error: true }))] });
    }).catch(() => {});
  }
  tl.retried = true;
  setTimeout(() => video.error && reloadVideo(), 500);
};
video.ontimeupdate = wake;
video.onloadeddata = wake;
video.onplay = video.onpause = () => {
  // (While the timeline is dragged the video pauses for a moment: the button does not flicker.)
  if (!(tl.drag && tl.playing)) drawPlay();
  tl.ended = video.paused && video.ended;
  wake();
};
const drawPlay = () => setText($("#play i"), video.paused ? "\uE768" : "\uE769");
// A selection up to the end loops too. (Only where it played to the end: a jump there while paused reports the end as well.)
video.onended = () => {
  const played = tl.ended;
  tl.ended = false;
  if (played && !tl.drag && trimmed()) { seekTo(tl.a); video.play().catch(() => {}); }
};
video.onclick = togglePlay;

/** Jump to a position. A new jump waits until the picture of the last one is there: while the mouse drags, this shows
 *  as many pictures as the decoder can manage, where jumping on every mouse move would show none. */
const seek = { want: null, keys: [], fast: false, rest: 0, at: 0, from: 0, speed: 0 };
const FAST = 14; // seconds of the clip per second of dragging
function seekTo(s) {
  clearTimeout(seek.rest);
  seek.fast = false;
  jump(s);
}
/** The same while the mouse drags: a fast drag goes from keyframe to keyframe (those are there at once), and where the
 *  mouse slows down or rests the exact picture follows. */
function dragTo(s) {
  const t = performance.now(), dt = Math.max(1, t - seek.at);
  seek.speed = seek.at && dt < 200 ? seek.speed * 0.6 + (0.4 * 1000 * Math.abs(s - seek.from)) / dt : 0;
  seek.at = t;
  seek.from = s;
  seek.fast = seek.speed > FAST && seek.keys.length > 1;
  clearTimeout(seek.rest);
  if (seek.fast) seek.rest = setTimeout(() => { seek.fast = false; if (!video.seeking) nextSeek(); }, 60);
  jump(s);
}
function jump(s) {
  seek.want = Math.max(0, Math.min(s, tl.dur));
  if (!video.seeking) nextSeek();
  wake();
}
function nextSeek() {
  if (seek.want == null) return;
  if (seek.fast) {
    const k = seek.keys.reduce((best, x) => (Math.abs(x - seek.want) < Math.abs(best - seek.want) ? x : best));
    if (Math.abs(k - video.currentTime) > 0.02) video.currentTime = k;
    return; // the exact position stays wanted
  }
  const s = seek.want;
  seek.want = null;
  video.currentTime = s;
}
video.onseeked = () => { nextSeek(); wake(); };
/** Where the player is, or where it is about to jump to. */
const now = () => seek.want ?? (parked || tl.resume || { pos: video.currentTime || 0 }).pos;

const trimmed = () => tl.dur > 0 && (tl.a > 0.01 || tl.b < tl.dur - 0.01);
function togglePlay() {
  if (video.paused) {
    if (trimmed() && !(now() >= tl.a && now() < tl.b - 0.05)) seekTo(tl.a);
    video.play().catch(() => {});
  } else video.pause();
}
function step(sec) { seekTo(now() + sec); }
function setRange(a, b) {
  a = Math.max(0, Math.min(a, tl.dur));
  b = Math.max(0, Math.min(b, tl.dur));
  if (b - a < MIN_RANGE) return;
  tl.a = a; tl.b = b;
  drawTimeline();
}
const tlX = (s) => (tl.dur ? (tl.w * s) / tl.dur : 0);
/** Everything on the timeline that only changes with the clip, the selection or the window. */
function drawTimeline() {
  const isTrim = trimmed();
  tlEl.classList.toggle("trimmed", isTrim);
  Object.assign($("#sel").style, { left: `${tlX(tl.a)}px`, width: `${tlX(tl.b) - tlX(tl.a)}px` });
  Object.assign($("#played").style, { left: `${tlX(tl.a)}px`, width: `${tlX(tl.b) - tlX(tl.a)}px` });
  $("#handle-a").style.transform = `translateX(${tlX(tl.a)}px)`;
  $("#handle-b").style.transform = `translateX(${tlX(tl.b)}px)`;
  $("#export").disabled = !isTrim || $("#export").dataset.busy === "1";
  $("#reset").classList.toggle("hidden", !isTrim);
  setText($("#sel-label"), isTrim
    ? t("sel", { a: fmtTime(tl.a), b: fmtTime(tl.b), d: (tl.b - tl.a).toFixed(1) })
    : t(fx.on ? "fx_sel_hint" : "sel_hint"));
  drawPos();
}
/** The moving parts: only moved, never laid out again (this runs for every frame). */
function drawPos() {
  const pos = now(), span = tl.b - tl.a;
  $("#playhead").style.transform = `translateX(${tlX(pos)}px)`;
  $("#played").style.transform = `scaleX(${span > 0 ? Math.min(1, Math.max(0, (pos - tl.a) / span)) : 0})`;
  setText($("#time"), `${fmtTime(pos)} / ${fmtTime(tl.dur)}`);
  if (perf.open && perf.data) $("#perf-now").style.transform = `translateX(${perf.w * (tl.dur ? Math.min(1, pos / tl.dur) : 0)}px)`;
}

const tlEl = $("#timeline");
// Sizes are read once per change, not for every frame.
new ResizeObserver(() => { tl.w = tlEl.clientWidth; drawTimeline(); }).observe(tlEl);
new ResizeObserver(() => { layoutCrop(); wake(); }).observe($("#video-wrap"));
const timeAt = (e) => { const r = tlEl.getBoundingClientRect(); return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) * tl.dur; };
tlEl.onpointerdown = (e) => {
  if (!tl.dur || e.button) return;
  tl.playing = !video.paused;
  tl.drag = e.target.id === "handle-a" ? "a" : e.target.id === "handle-b" ? "b" : "pos";
  tlEl.setPointerCapture(e.pointerId);
  if (tl.drag === "pos") seekTo(timeAt(e));
};
tlEl.onpointermove = (e) => {
  if (!tl.drag) return;
  if (!video.paused) video.pause(); // goes on after the drag
  const s = timeAt(e);
  if (tl.drag === "a") { setRange(Math.min(s, tl.b - MIN_RANGE), tl.b); dragTo(tl.a); }
  else if (tl.drag === "b") { setRange(tl.a, Math.max(s, tl.a + MIN_RANGE)); dragTo(tl.b); }
  else dragTo(s);
};
tlEl.onpointerup = tlEl.onpointercancel = tlEl.onlostpointercapture = () => {
  if (!tl.drag) return;
  tl.drag = null;
  if (seek.want != null) seekTo(seek.want); // exactly where the mouse let go
  // Not from the very end: playing would start over.
  if (tl.playing && (trimmed() || now() < tl.dur - 0.05)) {
    if (trimmed() && now() >= tl.b - 0.05) seekTo(tl.a); // a selection goes on from its own start
    video.play().catch(() => {});
  } else drawPlay();
  tl.playing = false;
  wake();
};

$("#play").onclick = togglePlay;
$("#set-in").onclick = () => setRange(now(), tl.b);
$("#set-out").onclick = () => setRange(tl.a, now());
$("#reset").onclick = () => setRange(0, tl.dur);
$("#back").onclick = () => leavePlayerTo("clips");
$("#volume").oninput = (e) => setVolume(e.target.value / 100);
$("#mute").onclick = () => setVolume(volume.level ? 0 : volume.before);
$$(".player-head [data-act]").forEach((b) => (b.onclick = () => state.current && clipAction(b.dataset.act, state.current)));

$("#export").onclick = async () => {
  if (!trimmed() || !state.current) return;
  const btn = $("#export"), label = $("#export span");
  btn.dataset.busy = "1";
  btn.disabled = true;
  label.textContent = t("exporting");
  const from = place(), np = await run("trim_clip", { path: state.current, start: tl.a, end: tl.b }).catch(() => null);
  btn.dataset.busy = "0";
  label.textContent = t("export");
  drawTimeline();
  if (np) await showResult(np, from, t("exported", { f: np.split("\\").pop() }));
};

/** Keys go into this field. (A slider takes none: the player's keys work after using it.) */
const takesKeys = (el) => el.tagName === "INPUT" && el.type !== "range";
document.addEventListener("keydown", (e) => {
  if (state.view !== "player" || takesKeys(e.target) || !$("#modal").classList.contains("hidden")) return;
  const k = e.key.toLowerCase();
  const actions = { " ": togglePlay, arrowleft: () => step(-5), arrowright: () => step(5), ",": () => step(-1 / 30),
    ".": () => step(1 / 30), i: () => setRange(now(), tl.b), o: () => setRange(tl.a, now()),
    m: () => jumpMarker(e.shiftKey ? -1 : 1),
    escape: () => (crop.on ? exitCrop() : leavePlayerTo("clips")) };
  if (actions[k]) { e.preventDefault(); actions[k](); }
});

// --------------------------------------------------------------- settings
/** Stream bitrates to choose from, in kbit/s (Twitch takes about 8 Mbit/s at most, YouTube up to 50). */
const STREAM_KBPS = [2500, 3500, 4500, 6000, 8000, 10000, 12000, 15000, 20000, 25000, 30000, 40000, 50000];
/** Stream quality by setting: [choices, more of them for a server of one's own, label]. Limits as in stream_limits in Rust. */
const STREAM_QUALITY = {
  stream_height: [[720, 900, 1080, 1440], [2160], (v) => (v === 2160 ? "4K" : `${v}p`)],
  stream_fps: [[30, 60], [120, 144, 165, 240], (v) => `${v} FPS`],
  stream_bitrate_kbps: [STREAM_KBPS, [75, 100, 150, 200, 250, 300, 400, 500].map((m) => m * 1000), (v) => `${fmtNum(v / 1000)} Mbit/s`],
};
/** The choices for the service picked; `values`: what to pick (default: what is picked now). The nearest one if it is not there. */
function fillStreamQuality(values) {
  const own = $("#stream_service").value === "custom";
  for (const [id, [usual, more, label]] of Object.entries(STREAM_QUALITY)) {
    const el = $(`#${id}`), list = own ? [...usual, ...more] : usual, want = values ? values[id] : +el.value;
    if (el.options.length !== list.length) el.innerHTML = list.map((v) => `<option value="${v}">${esc(label(v))}</option>`).join("");
    el.value = list.reduce((best, x) => (Math.abs(x - want) < Math.abs(best - want) ? x : best), list[0]);
  }
}
const paintRange = (el) => el.style.setProperty("--p", `${((el.value - el.min) / (el.max - el.min)) * 100}%`);
let autostartSaved = null; // (null: not known yet)
const hotkeys = { hotkey: "", hotkey_long: "", hotkey_screenshot: "", hotkey_marker: "", hotkey_replay: "", hotkey_session: "", hotkey_stream: "" };
let musicName = "";
let themeValue = "dark";
let devices = null; // [outputs, inputs]
let monitors = [];
/** A watermark picture that was picked but not applied yet: { file, url }. */
let pickedMark = null;
/** Own design in the form: accent color ("" = the theme's), the stored background picture (name, path) and one that
 *  was picked but not applied yet ({ file, url }, or "remove"). */
let accentValue = "";
let bgName = "", bgPath = "";
let pickedBg = null;

function row(label, hint, ctl, id = "") {
  return `<div class="srow"${id ? ` id="${id}"` : ""}><div class="label">${esc(label)}${hint ? `<div class="hint"${id ? ` id="${id}-hint"` : ""}>${esc(hint)}</div>` : ""}</div><div class="ctl">${ctl}</div></div>`;
}
const sw = (id) => `<label class="switch"><input type="checkbox" id="${id}"><span></span></label>`;
const sel = (id, opts, cls = "") => `<select id="${id}" class="${cls}">${opts.map(([v, l]) => `<option value="${esc(v)}">${esc(l)}</option>`).join("")}</select>`;
/** Toggle chips for the auto-clip categories of one game. */
const chips = (game, opts) => `<div class="chips" data-game="${game}">${opts.map(([v, l]) =>
  `<button class="chip-opt" data-cat="${v}">${esc(l)}</button>`).join("")}</div>`;
/** Apps whose sound can go into the clip: [name, exe files]. The mixer shows those that are in the clip, have sound
 * open now (playing_apps) or were added with "+ App"; that one offers the others. */
const SOUND_APPS = [
  ["Discord", ["discord.exe", "discordptb.exe", "discordcanary.exe"]], ["TeamSpeak", ["ts3client_win64.exe", "teamspeak.exe"]],
  ["Mumble", ["mumble.exe"]], ["Spotify", ["spotify.exe"]], ["Chrome", ["chrome.exe"]], ["Edge", ["msedge.exe"]],
  ["Firefox", ["firefox.exe"]], ["Opera", ["opera.exe"]],
  ["Guilded", ["guilded.exe"]], ["Brave", ["brave.exe"]], ["VLC", ["vlc.exe"]], ["Teams", ["ms-teams.exe", "teams.exe"]],
  ["Zoom", ["zoom.exe"]], ["Telegram", ["telegram.exe"]], ["WhatsApp", ["whatsapp.exe", "whatsapp.root.exe"]],
  ["Apple Music", ["applemusic.exe"]], ["TIDAL", ["tidal.exe"]], ["Deezer", ["deezer.exe"]],
];
/** Programs that have sound open now (playing_apps), offered as well. */
let playingApps = [];
/** Exe files of the apps added to the mixer: they stay in it also when they are taken out of the clip again. */
const mixerAdded = new Set();
/** Fader position (0 … FADER) and volume (1: as it plays, at most 2, as in Rust): squared, so that the quiet end is
 * not most of the way. 0 dB sits at 71 %. */
const FADER = 1000;
const faderToVol = (p) => Math.round(2 * (Math.min(FADER, Math.max(0, p)) / FADER) ** 2 * 1000) / 1000;
const volToFader = (v) => Math.round(Math.sqrt(Math.min(2, Math.max(0, Number.isFinite(v) ? v : 1)) / 2) * FADER);
function fmtDb(v) {
  if (v <= 0.001) return "-\u221e dB";
  const db = 20 * Math.log10(v), r = Math.abs(db) < 0.05 ? 0 : db;
  return `${r > 0 ? "+" : ""}${format("db").format(r)} dB`;
}
/** The marks of the meters' scale (dB). Green up to -20 dB, yellow up to -9 dB, red above (as in OBS). */
const DB_MARKS = [0, -10, -20, -30, -40, -50, -60];
/** Icons of the apps (exe file -> data URL, see app_icons); apps without one get a letter in a color of their own. */
const appIcons = new Map();
const iconHue = (name) => [...name].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 17);
function stripIcon(kind, name, exes) {
  if (kind === "game") return "<i>&#xE7FC;</i>";
  if (kind === "mic") return "<i>&#xE720;</i>";
  const url = exes.map((e) => appIcons.get(e)).find(Boolean);
  return url ? `<img src="${esc(url)}" alt="">` : `<b style="--hue:${iconHue(name)}">${esc(([...name.trim()][0] || "?").toUpperCase())}</b>`;
}
/** One channel strip of the mixer: icon, name and dB; scale, stereo meter and fader; button for in or out of the clip. */
function mixerStrip(kind, name, fader, attrs = "", tip = name, exes = []) {
  return `<div class="mx-strip" data-kind="${kind}"${attrs}><div class="mx-head">` +
    `<div class="mx-icon" aria-hidden="true">${stripIcon(kind, name, exes)}</div>` +
    `<div class="mx-name" title="${esc(tip)}">${esc(name)}</div><div class="mx-db"></div></div>` +
    `<div class="mx-body"><div class="mx-scale" aria-hidden="true">${DB_MARKS.map((d) => `<span style="top:${(-d / 60) * 100}%">${d}</span>`).join("")}</div>` +
    `<div class="mx-meter" aria-hidden="true">${'<div class="mx-bar"><i></i><b></b></div>'.repeat(2)}</div>` +
    `<div class="mx-groove"><input type="range" class="mx-fader" min="0" max="${FADER}" step="1" ${fader} aria-label="${esc(t("mx_volume_of", { n: name }))}"></div></div>` +
    `<button class="mx-mute" type="button"><i></i><span class="mx-state"></span></button></div>`;
}
/** The mixer: game and microphone (their faders are game_volume and mic_volume), then the apps (fillSoundApps). */
const mixer = () => `<div class="mixer" id="mixer"><div class="mx-console">` +
  `<div class="mx-group"><div class="mx-cap">${esc(t("mx_cap_main"))}</div><div class="mx-row">` +
  mixerStrip("game", t("mx_game"), 'id="game_volume"') + mixerStrip("mic", t("s_mic"), 'id="mic_volume"') + `</div></div>` +
  `<div class="mx-group mx-apps-group"><div class="mx-cap">${esc(t("mx_cap_apps"))}</div><div class="mx-row" id="mx-apps"></div></div>` +
  `</div><div class="mx-note hidden" id="mx-note"></div></div>`;
/** Exe files whose icon was asked for and is on its way or came. */
const iconsAsked = new Set();
/** Ask for the icons of the apps the mixer shows that it has none of yet, and put them in. */
async function loadAppIcons() {
  const strips = $$("#mx-apps .mx-strip");
  const exes = [...new Set(strips.flatMap((s) => s.dataset.exes.split("|")))].filter((e) => !appIcons.has(e) && !iconsAsked.has(e));
  if (!exes.length) return;
  exes.forEach((e) => iconsAsked.add(e));
  let got = {};
  try { got = (await invoke("app_icons", { exes })) || {}; } catch { got = {}; }
  for (const [e, url] of Object.entries(got)) if (url) appIcons.set(e, url);
  for (const s of $$("#mx-apps .mx-strip")) {
    const exs = s.dataset.exes.split("|");
    if (exs.some((e) => got[e])) s.querySelector(".mx-icon").innerHTML = stripIcon("app", s.querySelector(".mx-name").textContent, exs);
  }
  // (Programs that did not run are asked for again when the mixer is filled anew.)
  for (const e of exes) if (!got[e]) iconsAsked.delete(e);
}
/** The strips of the apps, `chosen` (exe files) in the clip. `keep`: fader positions that were moved and not applied stay. */
function fillSoundApps(chosen, keep = false) {
  const box = $("#mx-apps");
  if (!box) return;
  const vols = { ...((state.cfg && state.cfg.sound_volumes) || {}) };
  if (keep) for (const s of box.querySelectorAll(".mx-strip")) for (const e of s.dataset.exes.split("|")) vols[e] = faderToVol(+s.querySelector(".mx-fader").value);
  const on = new Set(chosen), known = new Set(SOUND_APPS.flatMap(([, exes]) => exes));
  const groups = SOUND_APPS.map(([name, exes]) => [name, exes]);
  for (const exe of [...chosen, ...playingApps, ...mixerAdded]) {
    if (!known.has(exe)) { known.add(exe); groups.push([exe.replace(/\.exe$/i, ""), [exe]]); }
  }
  const shown = ([, exes]) => exes.some((e) => on.has(e) || playingApps.includes(e) || mixerAdded.has(e));
  const volume = (exes) => { const e = exes.find((x) => Number.isFinite(vols[x])); return e ? vols[e] : 1; };
  const add = groups.filter((g) => !shown(g));
  box.innerHTML = groups.filter(shown).map(([name, exes]) =>
    mixerStrip("app", name, `value="${volToFader(volume(exes))}"`, ` data-exes="${esc(exes.join("|"))}"`, exes.join(", "), exes)).join("") +
    (add.length ? `<label class="mx-add" title="${esc(t("mx_add"))}"><i>&#xE710;</i><span>${esc(t("mx_add"))}</span>` +
      `<select id="mx-add-select" aria-label="${esc(t("mx_add"))}"><option value="">${esc(t("mx_add"))}</option>` +
      add.map(([name, exes]) => `<option value="${esc(exes.join("|"))}">${esc(name)}</option>`).join("") + `</select></label>` : "");
  for (const s of box.querySelectorAll(".mx-strip")) s.classList.toggle("on", s.dataset.exes.split("|").some((e) => on.has(e)));
  mixerState();
  watchMixerFit();
  loadAppIcons();
}
/** Whether the strips fit or scroll (CSS: `.mx-console.overflow`). Looked at again when the console changes size, e.g.
 * when the settings page is shown: hidden, it has none. (Function declarations only: the settings may be filled before
 * the lines here ran.) */
function markOverflow(c) {
  c.classList.toggle("overflow", c.scrollWidth > c.clientWidth + 1);
}
function watchMixerFit() {
  const w = watchMixerFit, c = $("#mixer .mx-console");
  w.observer ||= new ResizeObserver((entries) => { for (const e of entries) markOverflow(e.target); });
  if (c !== w.el) {
    if (w.el) w.observer.unobserve(w.el); // (the settings page was made anew)
    if (c) w.observer.observe(c);
    w.el = c;
  }
  if (c) markOverflow(c);
}
/** The exe files of the apps in the clip. */
const chosenSoundApps = () => $$("#mx-apps .mx-strip.on").flatMap((s) => s.dataset.exes.split("|"));
/** The volumes of the apps: those of the mixer, and those of the settings for apps it does not show. 1 is not written. */
function mixerVolumes() {
  const out = { ...((state.cfg && state.cfg.sound_volumes) || {}) };
  for (const s of $$("#mx-apps .mx-strip")) {
    const v = faderToVol(+s.querySelector(".mx-fader").value);
    for (const e of s.dataset.exes.split("|")) { if (v === 1) delete out[e]; else out[e] = v; }
  }
  return Object.fromEntries(Object.entries(out).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}
/** States of the strips. The choice of apps only counts with "game and chosen apps": with "everything you hear" every app is
 * in the clip (as loud as the game), without game sound none is. */
function mixerState() {
  const game = $("#game_audio").checked, mic = $("#mic").checked, apps = game && $("#audio_source").value === "apps";
  for (const s of $$("#mixer .mx-strip")) {
    const kind = s.dataset.kind, f = s.querySelector(".mx-fader"), b = s.querySelector(".mx-mute");
    const on = kind === "game" ? game : kind === "mic" ? mic : s.classList.contains("on");
    const usable = kind !== "app" || apps, inClip = usable ? on : game;
    s.classList.toggle("muted", !inClip);
    s.classList.toggle("off", !usable);
    setText(s.querySelector(".mx-state"), t(inClip ? "mx_in" : "mx_out"));
    b.disabled = f.disabled = !usable;
    setHtml(b.querySelector("i"), inClip ? "&#xE767;" : "&#xE74F;");
    setTitle(b, usable ? t(on ? "mx_take_out" : "mx_take_in") : "");
    b.setAttribute("aria-label", t(on ? "mx_take_out" : "mx_take_in"));
    b.setAttribute("aria-pressed", String(!on));
    const v = faderToVol(+f.value);
    setText(s.querySelector(".mx-db"), fmtDb(v));
    setTitle(f, `${Math.round(v * 100)} % \u00b7 ${t("mx_reset")}`);
  }
  setHint("mixer-row", t(apps || !game ? "h_mixer" : "h_mixer_all"));
}
/** The meters while the mixer is on screen: audio_levels gives the levels before the faders, they are applied here. */
const meters = new WeakMap();
let levelsPolling = false;
async function pollLevels() {
  const m = $("#mixer");
  if (!m || m.offsetParent === null || document.hidden) return setTimeout(pollLevels, 400);
  let lv = null;
  try { lv = await invoke("audio_levels"); } catch { /* (silence) */ }
  showLevels(lv);
  // (Slower while another window is in front, a game say: every ask goes through Windows' sound sessions.)
  setTimeout(pollLevels, document.hasFocus() ? 60 : 400);
}
function showLevels(lv) {
  const now = performance.now();
  for (const s of $$("#mixer .mx-strip")) {
    const kind = s.dataset.kind;
    let raw = null;
    if (lv && kind !== "app") raw = lv[kind] || null;
    else if (lv) raw = s.dataset.exes.split("|").reduce((p, e) => (lv.apps[e] ? [Math.max(p[0], lv.apps[e][0]), Math.max(p[1], lv.apps[e][1])] : p), [0, 0]);
    s.classList.toggle("idle", !raw);
    const gain = faderToVol(+s.querySelector(".mx-fader").value);
    const st = meters.get(s) || { at: now, d: [0, 0], h: [0, 0], ht: [0, 0] };
    const dt = Math.min(0.5, (now - st.at) / 1000);
    st.at = now;
    s.querySelectorAll(".mx-bar").forEach((bar, i) => {
      const x = raw ? (Number(raw[i]) || 0) * gain : 0;
      const f = x > 0 ? Math.min(1, Math.max(0, (20 * Math.log10(x) + 60) / 60)) : 0;
      st.d[i] = Math.max(f, st.d[i] - dt * 0.5); // (falls 30 dB a second)
      if (f >= st.h[i]) { st.h[i] = f; st.ht[i] = now; } else if (now - st.ht[i] > 1500) st.h[i] = Math.max(f, st.h[i] - dt * 0.5);
      bar.style.setProperty("--l", st.d[i].toFixed(3));
      bar.style.setProperty("--h", st.h[i].toFixed(3));
    });
    meters.set(s, st);
  }
  const note = $("#mx-note");
  if (note) {
    const show = !!lv && !lv.live && $("#mic").checked;
    note.classList.toggle("hidden", !show);
    setText(note, show ? t("mx_note") : "");
  }
}
/** Pages of the settings: [id, icon]. Their texts are "sec_" + id. */
const SECTIONS = [["general", "&#xE713;"], ["capture", "&#xE714;"], ["auto", "&#xE945;"], ["video", "&#xE7F4;"], ["audio", "&#xE767;"],
  ["stream", "&#xE93E;"], ["phone", "&#xE8EA;"], ["share", "&#xE72D;"], ["storage", "&#xEDA2;"], ["montage", "&#xE8B2;"]];
const section = (id, html) => `<div class="set-sec" data-sec="${id}">${html}</div>`;
const group = (title, rows) => `<section class="sgroup"><div class="group-title">${esc(title)}</div><div class="group">${rows.join("")}</div></section>`;

/** The form of the settings is built on the first visit. False: not possible, the settings could not be read. */
async function needSettings() {
  if (!state.cfg) state.cfg = await invoke("get_config").catch(() => null);
  if (!state.cfg) return false;
  if (!$("#language")) { buildSettings(); fillSettings(); }
  return true;
}
/** Devices, monitors and the rest may have changed since the last visit. What fails or takes long leaves the form as it is. */
const refreshSettings = oneAtATime(async () => {
  if (!(await needSettings())) return toast(t("settings_failed"), { error: true });
  if (unsavedSettings()) return;
  const shown = state.cfg, ask = (cmd) => invoke(cmd).catch(() => null);
  const [cfg, devs, autostart, mons, apps] = await Promise.all(["get_config", "list_devices", "get_autostart", "list_monitors", "playing_apps"].map(ask));
  devices = devs || devices;
  monitors = mons || monitors;
  fillDevices();
  if (apps) {
    playingApps = apps;
    fillSoundApps(chosenSoundApps(), true); // (keeps what was switched or moved meanwhile)
  }
  updateLabels();
  const late = unsavedSettings() || state.cfg !== shown; // edited or applied in the meantime
  if (autostart !== null && (!late || autostartSaved === null)) { autostartSaved = autostart; showAutostart(); }
  if (late || !cfg || JSON.stringify(cfg) === JSON.stringify(shown)) return;
  state.cfg = cfg;
  fillSettings();
});
/** (Until it is known, the switch cannot be used: "Apply" would turn it off.) */
function showAutostart() {
  if ($("#autostart")) Object.assign($("#autostart"), { checked: !!autostartSaved, disabled: autostartSaved === null });
}
/** The choices that depend on what is plugged in. What is chosen stays, also if it is not there any more. */
function fillDevices() {
  const fill = (id, options) => {
    const el = $(`#${id}`), chosen = el.value;
    setHtml(el, options(chosen).map(([v, l]) => `<option value="${esc(v)}">${esc(l)}</option>`).join(""));
    el.value = chosen;
  };
  fill("game_audio_device", (chosen) => deviceOptions(0, chosen));
  fill("mic_device", (chosen) => deviceOptions(1, chosen));
  fill("monitor", (chosen) => monitorOptions(chosen));
}
const deviceOptions = (i, chosen) => [["", t("dev_default")], ...(devices ? devices[i] : []).map((d) => [d, d]),
  ...(chosen && !(devices && devices[i].includes(chosen)) ? [[chosen, devices ? t("dev_missing", { d: chosen }) : chosen]] : [])];
function monitorOptions(chosen) {
  const opts = [["auto", t("mon_auto")], ...monitors.map((m) =>
    [String(m.index), t("mon_label", { n: m.index + 1, w: m.width, h: m.height }) + (m.primary ? t("mon_primary") : "")])];
  if (!opts.some(([v]) => v === String(chosen))) opts.push([String(chosen), `Monitor ${+chosen + 1}`]);
  return opts;
}
/** The usual values of a setting and the one that is set (by hand in config.json, say). */
const withValue = (usual, set) => [...new Set([...usual, ...(Number.isFinite(set) ? [set] : [])])].sort((a, b) => a - b);

function themePicker() {
  const opts = [["system", t("theme_system")], ["dark", t("theme_dark")], ["light", t("theme_light")], ["oled", t("theme_oled")], ["nord", t("theme_nord")]];
  return `<div class="themes">${opts.map(([v, l]) => {
    const th = v === "system" ? null : THEMES[v];
    const style = th ? `background:${th.bg};--sw-panel:${th.panel};--sw-accent:${th.accent}`
      : `background:linear-gradient(135deg,#141418 50%,#ffffff 50%);--sw-panel:transparent;--sw-accent:#ff5266`;
    return `<button class="theme-opt" data-theme-value="${v}"><span class="swatch" style="${style}"></span>${esc(l)}</button>`;
  }).join("")}</div>`;
}

function accentPicker() {
  return `<div class="accents"><button class="acc-opt acc-theme" data-accent="" title="${esc(t("accent_theme"))}" aria-label="${esc(t("accent_theme"))}"><span></span></button>` +
    ACCENTS.map((c) => `<button class="acc-opt" data-accent="${c}" style="--sw:${c}" aria-label="${c}"><span></span></button>`).join("") +
    `<label class="acc-opt acc-custom" title="${esc(t("accent_custom"))}"><input type="color" id="accent-custom" aria-label="${esc(t("accent_custom"))}"><span><i>&#xE790;</i></span></label></div>`;
}
function backgroundPicker() {
  return `<div class="bg-pick"><div id="bg-preview" class="bg-preview"><span>${esc(t("bg_none"))}</span></div>` +
    `<div class="bg-btns"><button id="bg-choose" class="ghost"><i>&#xEB9F;</i><span></span></button>` +
    `<button id="bg-remove" class="ghost"><i>&#xE74D;</i>${esc(t("bg_remove"))}</button></div>` +
    `<input type="file" id="bg-file" class="hidden" accept=".png,.jpg,.jpeg,.jfif,.webp,.bmp,.gif,.avif"></div>`;
}

/** (Re)build the settings form in the current language. */
function buildSettings() {
  cancelCapture();
  const cfg = state.cfg;
  const packaged = !!(state.info && state.info.packaged);
  const secs = withValue([15, 20, 30, 45, 60, 90, 120, 180, 300], cfg.clip_seconds);
  const longSecs = withValue([60, 90, 120, 180, 300, 600], cfg.clip_seconds_long);
  const days = (set) => withValue([0, 7, 14, 30, 60, 90], set).map((n) => [n, n ? t("after_days", { n }) : t("never")]);
  const [never, ...later] = days(cfg.archive_days);
  const cs2 = state.info ? state.info.cs2 : "";
  const cs2Text = cs2 === "ok" ? t("cs2_ok") : cs2 === "missing" ? t("cs2_missing") : cs2 ? t("cs2_error", { e: cs2 }) : "";
  const hkBtn = (id) => `<button id="${id}" class="hotkey-btn"></button>`;

  $("#set-nav").innerHTML = SECTIONS.map(([id, icon]) =>
    `<button class="snav" data-sec="${id}" title="${esc(t("sec_" + id))}"><i>${icon}</i><span>${esc(t("sec_" + id))}</span></button>`).join("");
  $$("#set-nav .snav").forEach((b) => (b.onclick = () => showSection(b.dataset.sec)));
  $("#settings-groups").innerHTML = section("general",
    group(t("g_design"), [
      row(t("s_theme"), "", themePicker()),
      row(t("s_accent"), t("h_accent"), accentPicker(), "accent-row"),
      row(t("s_bg"), t("h_bg"), backgroundPicker(), "bg-row"),
      row(t("s_bg_dim"), t("h_bg_dim"), `<span class="muted" id="background_dim-label"></span><input type="range" id="background_dim" min="0" max="95" step="5">`, "bg-dim-row"),
      row(t("s_bg_blur"), t("h_bg_blur"), `<span class="muted" id="background_blur-label"></span><input type="range" id="background_blur" min="0" max="40" step="2">`, "bg-blur-row"),
    ]) +
    group(t("g_general"), [
      row(t("s_lang"), "", sel("language", [["auto", t("lang_auto")], ["de", "Deutsch"], ["en", "English"]], "narrow")),
      row(t("s_autogame"), t("h_autogame"), sw("auto_game")),
      row(t("s_start"), t("h_start"), sw("start_buffer_on_launch")),
      row(t("s_sound"), t("h_sound"), `<button id="sound-test" class="ghost">${esc(t("sound_test"))}</button><span class="muted" id="sound_volume-label"></span><input type="range" id="sound_volume" min="5" max="100" step="5" aria-label="${esc(t("s_vol"))}">${sw("sound_feedback")}`, "sound-row"),
      row(t("s_overlay"), t("h_overlay"), sw("overlay")),
      row(t("s_notices"), t("h_notices"), sw("windows_notices")),
      packaged ? row(t("s_autostart"), t("h_autostart_store"), "") : row(t("s_autostart"), t("h_autostart"), sw("autostart")),
    ]) +
    (packaged ? "" : group(t("g_updates"), [
      row(t("version", { v: state.info ? state.info.version : "" }), "",
        `<span class="muted" id="upd-result"></span><button id="upd-check" class="ghost">${esc(t("upd_check_now"))}</button>`),
      row(t("s_upd_check"), t("h_upd_check"), sw("update_check")),
    ])) +
    group(t("s_debug"), [
      row("cliptool.log", "", `<button id="logs" class="ghost">${esc(t("logs"))}</button>`),
    ])) +
    section("capture", group(t("g_capture"), [
      row(t("s_hotkey"), t("h_hotkey"), hkBtn("hotkey"), "hotkey-row"),
      row(t("s_clip_len"), "", sel("clip_seconds", secs.map((s) => [s, `${s} s`]), "narrow")),
      row(t("s_hotkey_long"), t("h_hotkey_long"), hkBtn("hotkey_long"), "hotkey_long-row"),
      row(t("s_long_len"), "", sel("clip_seconds_long", longSecs.map((s) => [s, s >= 120 ? `${s / 60} min` : `${s} s`]), "narrow")),
      row(t("s_hotkey_shot"), t("h_hotkey_shot"), hkBtn("hotkey_screenshot"), "hotkey_screenshot-row"),
      row(t("s_hotkey_marker"), t("h_hotkey_marker"), hkBtn("hotkey_marker"), "hotkey_marker-row"),
      row(t("s_hotkey_replay"), t("h_hotkey_replay"), hkBtn("hotkey_replay"), "hotkey_replay-row"),
      row(t("s_replay_len"), "", sel("replay_seconds", [5, 10, 15, 20, 30].map((s) => [s, `${s} s`]), "narrow")),
      row(t("s_buffer"), t("h_buffer"), `<input id="buffer_seconds" type="number" min="30" max="1800" step="30" class="narrow"><span class="unit">s</span>`),
      row(t("s_buffer_mode"), "", sel("buffer_mode", [["auto", t("bm_auto")], ["ram", t("bm_ram")], ["disk", t("bm_disk")]]), "buffer-mode-row"),
      row(t("s_folder"), "", `<input id="output_dir" class="path">`),
    ]) +
    group(t("g_session"), [
      row(t("s_hotkey_session"), t("h_hotkey_session"), hkBtn("hotkey_session"), "hotkey_session-row"),
      row(t("s_session_auto"), t("h_session_auto"), sw("session_auto")),
      row(t("s_recap"), t("h_recap"), sw("session_recap")),
      row(t("s_recap_now"), t("h_recap_now"), `<span class="muted" id="recap-result"></span><button id="recap-now" class="ghost">${esc(t("bestof_now"))}</button>`, "recap-now-row"),
    ])) +
    section("auto", group(t("g_auto"), [
      row(t("s_autoclips"), t("h_autoclips"), sw("auto_clips")),
      row("Counter-Strike 2", cs2Text, chips("cs2", [["knife", "Knife"], ["1k", "1K"], ["2k", "2K"], ["3k", "3K"], ["4k", "4K"], ["ace", "Ace"]])),
      row("League of Legends", "", chips("lol", [["1k", "Kill"], ["2k", "Double"], ["3k", "Triple"], ["4k", "Quadra"], ["ace", "Penta"]])),
      row("VALORANT", t("h_auto_valo2"), chips("valorant", [["1k", "1K"], ["2k", "2K"], ["3k", "3K"], ["4k", "4K"], ["ace", "Ace"], ["clutch", "Clutch"]])),
      row(t("s_riot_name"), t("h_riot_name"), `<input id="riot_name" class="narrow" style="width:200px" placeholder="${esc(t("riot_name_ph"))}" spellcheck="false">`),
    ])) +
    section("video", group(t("g_video"), [
      row(t("s_monitor"), "", `${sel("monitor", monitorOptions(cfg.monitor))}<button id="preview" class="ghost">${esc(t("preview"))}</button>`),
      row(t("s_window"), t("h_window"), sw("capture_window")),
      row(t("s_fps"), "", sel("fps", withValue([30, 60, 120, 144, 165, 240], cfg.fps).map((f) => [f, `${f} FPS`]), "narrow")),
      row(t("s_format"), "", sel("codec", [["h264", t("codec_h264")], ["hevc", t("codec_hevc")], ["av1", t("codec_av1")]])),
      row(t("s_encoder"), "", sel("encoder", [["auto", t("enc_auto")], ["nvenc", "NVIDIA NVENC"], ["amf", "AMD AMF"], ["qsv", "Intel Quick Sync"], ["cpu", t("enc_cpu")]])),
      row(t("s_quality"), "", `<span class="muted" id="quality-label"></span><input type="range" id="quality" min="14" max="34" style="direction: rtl">`),
      row(t("s_bitrate"), t("h_bitrate_auto"), `<label class="muted" style="display:flex;gap:8px;align-items:center">${esc(t("bitrate_auto"))}${sw("bitrate_auto")}</label><input id="max_bitrate_mbps" type="number" min="5" max="${MAX_MBPS}" step="5" class="narrow"><span class="unit">Mbit/s</span>`, "bitrate-row"),
      row(t("s_cost"), "", `<button id="save-space" class="ghost">${esc(t("save_space"))}</button>`, "cost-row"),
      row(t("s_mouse"), "", sw("draw_mouse")),
      row(t("s_perf_data"), t("h_perf_data"), sw("perf_data")),
      row(t("s_perf"), t("h_perf"), sel("perf_profile", [["performance", t("perf_performance")], ["balanced", t("perf_balanced")], ["quality", t("perf_quality")]])),
      row(t("s_hdr"), t("h_hdr"), sw("hdr_tonemap")),
    ])) +
    section("audio", group(t("g_audio"), [
      row(t("s_game"), t("h_game"), sw("game_audio")),
      row(t("s_audio_source"), t("h_audio_source"), sel("audio_source", [["apps", t("as_apps")], ["system", t("as_system")]]), "audio-source-row"),
      row(t("s_out"), "", sel("game_audio_device", deviceOptions(0, cfg.game_audio_device)), "out-device-row"),
      row(t("s_mic"), "", sw("mic"), "mic-row"),
      row(t("s_mic_dev"), "", sel("mic_device", deviceOptions(1, cfg.mic_device))),
      row(t("s_denoise"), t("h_denoise"), sel("mic_denoise", [["off", t("dn_off")], ["normal", t("dn_normal")], ["strong", t("dn_strong")]], "narrow")),
      row(t("s_tracks"), t("h_tracks3"), sw("separate_tracks")),
    ]) +
    group(t("g_mixer"), [row(t("s_mixer"), t("h_mixer"), mixer(), "mixer-row")])) +
    section("stream", group(t("g_stream"), [
      row(t("s_stream_service"), "", sel("stream_service", [["twitch", "Twitch"], ["youtube", "YouTube"], ["custom", t("stream_custom")]], "mid")),
      row(t("s_stream_server"), t("h_stream_server"), `<input id="stream_server" class="path" placeholder="rtmp://…" spellcheck="false">`, "stream-server-row"),
      row(t("s_stream_key"), t("h_stream_key"), `<input id="stream_key" type="password" class="path key" autocomplete="off" spellcheck="false"><button id="stream-key-show" class="icon-btn" title="${esc(t("stream_key_show"))}"><i>&#xE7B3;</i></button>`),
      row(t("s_stream_quality"), t("h_stream_quality"), sel("stream_height", [], "tiny") + sel("stream_fps", [], "tiny") + sel("stream_bitrate_kbps", [], "tiny"), "stream-quality-row"),
      row(t("s_hotkey_stream"), t("h_hotkey_stream"), hkBtn("hotkey_stream"), "hotkey_stream-row"),
      row(t("s_twitch_channel"), t("h_twitch_channel"), `<input id="twitch_channel" class="narrow" style="width:200px" spellcheck="false" placeholder="${esc(t("twitch_channel_ph"))}">`, "twitch-row"),
      row(t("s_overlay_chat"), t("h_overlay_chat"), sel("overlay_chat_pos", [["bl", t("pos_bl")], ["br", t("pos_br")], ["tl", t("pos_tl")], ["tr", t("pos_tr")]], "mid") + sw("overlay_chat"), "overlay-chat-row"),
      row(t("s_overlay_alerts"), t("h_overlay_alerts"), sw("overlay_alerts"), "overlay-alerts-row"),
      row(t("s_overlay_text"), t("h_overlay_text"), `<input id="overlay_text" class="path" maxlength="120" spellcheck="false" placeholder="${esc(t("overlay_text_ph"))}">`),
    ])) +
    section("phone", group(t("g_remote"), [
      row(t("s_remote"), t("h_remote"), sw("remote_enabled")),
      row(t("s_remote_qr"), t("h_remote_qr"), `<button id="remote-qr" class="ghost">${esc(t("remote_show"))}</button>`, "remote-qr-row"),
      row(t("s_away"), t("h_away"), sw("away_enabled"), "away-row"),
      row(t("s_away_control"), t("h_away_control"), sw("away_control"), "away-control-row"),
      row(t("s_relay"), t("h_relay"), `<input id="relay_code" type="password" class="path key" autocomplete="off" spellcheck="false" placeholder="https://…#…">`, "relay-row"),
    ])) +
    section("share", group(t("g_share"), [
      row(t("s_webhook"), t("h_webhook"), `<input id="discord_webhook" type="password" class="path key" autocomplete="off" placeholder="https://discord.com/api/webhooks/…" spellcheck="false">`),
      row(t("s_share_host"), t("h_share_host"), sel("share_host", [["litterbox", t("host_litterbox")], ["catbox", t("host_catbox")]])),
    ]) +
    group(t("g_watermark"), [
      row(t("s_watermark"), t("h_watermark"), sw("watermark")),
      row(t("s_wm_kind"), "", sel("watermark_kind", [["text", t("wm_text")], ["image", t("wm_image")]], "narrow")),
      row(t("s_wm_text"), "", `<input id="watermark_text" class="path" maxlength="60" spellcheck="false" placeholder="${esc(t("wm_text_ph"))}">`, "wm-text-row"),
      row(t("s_wm_image"), t("h_wm_image"), `<img id="wm-preview" class="wm-preview hidden" alt=""><span id="wm-none" class="muted">${esc(t("wm_none"))}</span><button id="wm-pick" class="ghost">${esc(t("wm_pick"))}</button><input type="file" id="wm-file" class="hidden" accept=".png,.jpg,.jpeg,.webp,.bmp">`, "wm-image-row"),
      row(t("s_wm_pos"), "", sel("watermark_pos", [["tl", t("pos_tl")], ["tr", t("pos_tr")], ["bl", t("pos_bl")], ["br", t("pos_br")]], "narrow")),
    ])) +
    section("storage", group(t("g_storage"), [
      row(t("s_cleanup_days"), "", sel("cleanup_days", days(cfg.cleanup_days), "narrow")),
      row(t("s_cleanup_gb"), t("h_cleanup"), sel("cleanup_max_gb", withValue([0, 10, 25, 50, 100, 250], cfg.cleanup_max_gb).map((n) => [n, n ? `${n} GB` : t("unlimited")]), "narrow")),
      row(t("s_archive"), t("h_archive"), sel("archive_days", [never, ["game", t("after_game")], ...later], "mid"), "archive-row"),
      row(t("s_archive_favs"), "", sw("archive_favorites")),
      row(t("s_archive_now"), t("h_archive_now"), `<span class="muted" id="archive-result"></span><button id="archive-now" class="ghost">${esc(t("archive_now"))}</button>`, "archive-now-row"),
      row("", "", `<span class="muted" id="cleanup-result"></span><button id="cleanup-now" class="ghost">${esc(t("cleanup_now"))}</button>`, "cleanup-now-row"),
    ])) +
    section("montage", group(t("g_montage"), [
      row(t("s_transition"), "", transitionSelect("montage_transition")),
      row(t("s_beats"), t("h_beats"), sw("montage_beats")),
      row(t("s_music"), t("h_music"), musicPicker("set"), "music-row"),
      row(t("s_music_vol"), "", `<span class="muted" id="montage_music_volume-label"></span><input type="range" id="montage_music_volume" min="0" max="100" step="5">`),
      row(t("s_game_vol"), "", `<span class="muted" id="montage_game_volume-label"></span><input type="range" id="montage_game_volume" min="0" max="100" step="5">`),
      row(t("s_bestof"), t("h_bestof"), sw("bestof_weekly")),
      row(t("s_bestof_now"), t("h_bestof_now"), `<span class="muted" id="bestof-result"></span><button id="bestof-now" class="ghost">${esc(t("bestof_now"))}</button>`, "bestof-now-row"),
    ]));
  showSection(state.section || "general");
  if (!packaged) $("#upd-check").onclick = checkUpdateNow;
  wireMusic("set", () => musicName, (v) => { musicName = v; setDirty(true); });
  $("#wm-pick").onclick = () => $("#wm-file").click();
  $("#wm-file").onchange = async (e) => {
    const f = e.target.files[0];
    e.target.value = "";
    if (!f) return;
    if (f.size > UPLOAD_MAX.store_watermark) return toast(t("file_too_big", { mb: 20 }), { error: true });
    // It is stored with "Apply": until then "Discard" goes back to the picture before.
    const url = await new Promise((res) => { const r = new FileReader(); r.onload = r.onerror = () => res(r.result); r.readAsDataURL(f); });
    if (!url) return;
    pickedMark = { file: f, url };
    showWatermarkPreview();
    setDirty(true);
  };
  $("#save-space").onclick = saveSpace;
  $("#preview").onclick = previewMonitor;
  $("#sound-test").onclick = () => invoke("test_sound", { volume: +$("#sound_volume").value });
  $("#stream-key-show").onclick = () => {
    const k = $("#stream_key");
    k.type = k.type === "password" ? "text" : "password";
  };
  $("#logs").onclick = () => invoke("clip_action", { action: "logs", path: "" });
  for (const id of Object.keys(hotkeys)) $(`#${id}`).onclick = () => captureHotkey(id);
  $$("#settings-groups .chips[data-game] .chip-opt").forEach((b) => (b.onclick = () => { b.classList.toggle("on"); setDirty(true); }));
  // In or out of the clip. (The strips of the apps are made anew when the list of programs with sound changes.)
  $("#mixer").onclick = (e) => {
    const b = e.target.closest(".mx-mute");
    if (!b || b.disabled) return;
    const s = b.closest(".mx-strip");
    if (s.dataset.kind === "app") {
      for (const x of s.dataset.exes.split("|")) mixerAdded.add(x); // (stays in the mixer when it is out of the clip)
      s.classList.toggle("on");
      mixerState();
      setDirty(true);
      return;
    }
    // (Game and microphone: their switches above.)
    const box = $(s.dataset.kind === "game" ? "#game_audio" : "#mic");
    box.checked = !box.checked;
    box.dispatchEvent(new Event("change", { bubbles: true }));
  };
  $("#mixer").ondblclick = (e) => {
    const f = e.target.closest(".mx-fader");
    if (!f || f.disabled) return;
    f.value = volToFader(1);
    f.dispatchEvent(new Event("input", { bubbles: true }));
  };
  // "+ App": in the mixer and in the clip.
  $("#mixer").addEventListener("change", (e) => {
    if (e.target.id !== "mx-add-select" || !e.target.value) return;
    const exes = e.target.value.split("|");
    for (const x of exes) mixerAdded.add(x);
    fillSoundApps([...chosenSoundApps(), ...exes], true);
    setDirty(true);
  });
  if (!levelsPolling) { levelsPolling = true; pollLevels(); }
  // (`out` is looked up when it is written: "Apply" may have built the form anew meanwhile.)
  $("#recap-now").onclick = () => nowJob("recap-now", async () => {
    const out = () => $("#recap-result"), from = place();
    out().textContent = t("bestof_making");
    try {
      const p = await invoke("make_recap");
      out().textContent = "";
      await showResult(p, from, t("exported", { f: p.split("\\").pop() }));
    } catch (e) { out().textContent = String(e); }
  });
  $("#archive-now").onclick = () => nowJob("archive-now", async () => {
    const out = () => $("#archive-result");
    out().textContent = t("archive_busy", { done: 0, total: "…" });
    try {
      const [n, saved] = await invoke("archive_now");
      out().textContent = n ? t("archive_done", { n, size: fmtSize(saved) }) : t("archive_nothing");
      loadClips();
    } catch (e) {
      // (One runs in the background already: its progress comes here, see "archive-progress".)
      out().textContent = String(e) === "archive-running" ? t("archive_running") : String(e);
    }
  });
  $("#remote-qr").onclick = () => showRemote();
  $("#bestof-now").onclick = () => nowJob("bestof-now", async () => {
    const out = () => $("#bestof-result"), from = place();
    out().textContent = t("bestof_making");
    try {
      const p = await invoke("make_bestof");
      out().textContent = "";
      await showResult(p, from, t("exported", { f: p.split("\\").pop() }));
    } catch (e) { out().textContent = String(e); }
  });
  $("#cleanup-now").onclick = () => nowJob("cleanup-now", async () => {
    // Many clips may go at once (to the recycle bin): asked first. (With nothing set nothing goes.)
    const c = state.cfg;
    if ((c.cleanup_days || c.cleanup_max_gb) && !(await modal({ title: t("cleanup_now"), body: t("cleanup_ask"), ok: t("cleanup_now") }))) return;
    try {
      const [n, bytes] = await invoke("cleanup_now");
      $("#cleanup-result").textContent = t("cleanup_done", { n, size: fmtSize(bytes) });
    } catch (e) { $("#cleanup-result").textContent = String(e); }
    loadClips();
  });
  $$(".theme-opt").forEach((b) => (b.onclick = () => {
    themeValue = b.dataset.themeValue;
    state.previewTheme = themeValue; // live preview; "Discard" switches back
    applyTheme(themeValue);
    markTheme();
    setDirty(true);
  }));
  $$(".acc-opt[data-accent]").forEach((b) => (b.onclick = () => { accentValue = b.dataset.accent; previewDesign(); setDirty(true); }));
  $("#accent-custom").addEventListener("input", (e) => { accentValue = e.target.value.toLowerCase(); previewDesign(); });
  $("#bg-choose").onclick = () => $("#bg-file").click();
  $("#bg-file").onchange = async (e) => {
    const f = e.target.files[0];
    e.target.value = "";
    if (!f) return;
    if (f.size > 40e6) return toast(t("bg_too_big"), { error: true });
    // Stored with "Apply": until then "Discard" goes back to the picture before. (The preview is made smaller first: a
    // picture of many megabytes as it is would make every move of the sliders slow.)
    const url = await previewPicture(f);
    if (!url) return toast(t("bg_invalid"), { error: true });
    pickedBg = { file: f, url };
    previewDesign();
    setDirty(true);
  };
  $("#bg-remove").onclick = () => { pickedBg = "remove"; previewDesign(); setDirty(true); };
  for (const id of ["background_dim", "background_blur"]) $(`#${id}`).addEventListener("input", previewDesign);
}
/** A picture as a small JPEG data URL (at most 2560 px wide), or as it is if that fails; null: not a picture. */
async function previewPicture(file) {
  try {
    const bmp = await createImageBitmap(file);
    const k = Math.min(1, 2560 / bmp.width, 2560 / bmp.height);
    const c = document.createElement("canvas");
    c.width = Math.max(1, Math.round(bmp.width * k));
    c.height = Math.max(1, Math.round(bmp.height * k));
    c.getContext("2d").drawImage(bmp, 0, 0, c.width, c.height);
    bmp.close();
    return c.toDataURL("image/jpeg", 0.88);
  } catch {
    return null;
  }
}
/** The design as set in the form (shown at once, saved with "Apply"). */
function formDesign() {
  const bg = pickedBg === "remove" ? "" : pickedBg ? pickedBg.url : bgName && bgPath ? fileUrl(bgPath) : "";
  return { accent: accentValue, bg, dim: +$("#background_dim").value, blur: +$("#background_blur").value };
}
function previewDesign() {
  state.previewDesign = formDesign();
  applyDesign(state.previewDesign);
  markDesign();
}
function markDesign() {
  const custom = !!accentValue && !ACCENTS.includes(accentValue);
  $$(".acc-opt[data-accent]").forEach((b) => b.classList.toggle("active", b.dataset.accent === accentValue));
  const c = $(".acc-custom");
  c.classList.toggle("active", custom);
  if (custom) c.style.setProperty("--sw", accentValue); else c.style.removeProperty("--sw");
  $("#accent-custom").value = accentValue || "#ff5266";
  const d = formDesign();
  const prev = $("#bg-preview");
  prev.style.backgroundImage = d.bg ? `url("${d.bg}")` : "";
  prev.classList.toggle("empty", !d.bg);
  $("#bg-choose span").textContent = t(d.bg ? "bg_change" : "bg_pick");
  $("#bg-remove").classList.toggle("hidden", !d.bg);
  $("#bg-dim-row").classList.toggle("hidden", !d.bg);
  $("#bg-blur-row").classList.toggle("hidden", !d.bg);
}
/** Show one page of the settings (and end a search in them). */
function showSection(id) {
  cancelCapture();
  state.section = id;
  $("#set-search").value = "";
  findSettings();
  $(".settings-scroll").scrollTop = 0;
}
/** Search in the settings: every row that contains the words, on all pages. */
function findSettings() {
  const q = $("#set-search").value.trim().toLowerCase();
  let hits = 0;
  for (const sec of $$("#settings-groups .set-sec")) {
    let any = false;
    for (const g of sec.querySelectorAll(".sgroup")) {
      const head = g.querySelector(".group-title").textContent.toLowerCase();
      let rows = 0;
      for (const r of g.querySelectorAll(".srow")) {
        const ok = !q || head.includes(q) || r.textContent.toLowerCase().includes(q);
        r.classList.toggle("nomatch", !ok);
        if (ok && !r.classList.contains("hidden")) rows++;
      }
      g.classList.toggle("nomatch", !rows);
      any ||= rows > 0;
    }
    if (q && any) hits++;
    sec.classList.toggle("open", q ? any : sec.dataset.sec === state.section);
  }
  $$("#set-nav .snav").forEach((b) => b.classList.toggle("active", !q && b.dataset.sec === state.section));
  $("#set-none").classList.toggle("hidden", !q || hits > 0);
}
$("#set-search").oninput = () => { findSettings(); $(".settings-scroll").scrollTop = 0; };
// (File pickers say themselves when there is something to apply: an upload that failed changes nothing.)
const formEdited = (e) => { if (e.target.type !== "file") { updateLabels(); setDirty(true); } };
$("#settings-groups").addEventListener("input", formEdited);
$("#settings-groups").addEventListener("change", formEdited);

function markTheme() {
  $$(".theme-opt").forEach((b) => b.classList.toggle("active", b.dataset.themeValue === themeValue));
}

/** Choose `value` in a list, also if it is none of the usual ones: an empty list would be saved as 0 or nothing. */
function choose(el, value) {
  el.value = value;
  if (el.value !== String(value)) {
    el.add(new Option(String(value), value));
    el.value = value;
  }
}
function fillSettings() {
  cancelCapture();
  const c = state.cfg;
  const set = (k) => { const el = $(`#${k}`); if (el.tagName === "SELECT") choose(el, c[k] ?? ""); else el.value = c[k] ?? ""; };
  for (const k of ["language", "clip_seconds", "clip_seconds_long", "buffer_seconds", "output_dir", "fps", "codec", "encoder",
    "quality", "max_bitrate_mbps", "game_audio_device", "mic_device", "discord_webhook", "cleanup_days", "cleanup_max_gb",
    "buffer_mode", "perf_profile", "audio_source", "mic_denoise", "stream_service", "stream_server", "stream_key", "share_host"]) set(k);
  // A value set by hand in config.json that is not in the list: the nearest one.
  $("#replay_seconds").value = [5, 10, 15, 20, 30].reduce((best, x) => (Math.abs(x - c.replay_seconds) < Math.abs(best - c.replay_seconds) ? x : best), 5);
  fillStreamQuality(c);
  $("#stream_key").type = "password";
  for (const k of ["draw_mouse", "game_audio", "mic", "start_buffer_on_launch", "sound_feedback", "auto_game", "bitrate_auto",
    "overlay", "windows_notices", "auto_clips", "capture_window", "separate_tracks", "bestof_weekly", "watermark", "hdr_tonemap", "session_auto",
    "overlay_chat", "overlay_alerts", "perf_data", "session_recap", "montage_beats", "archive_favorites",
    "remote_enabled", "away_enabled", "away_control"]) $(`#${k}`).checked = !!c[k];
  for (const k of ["twitch_channel", "overlay_text", "overlay_chat_pos", "archive_days", "relay_code"]) set(k);
  if (c.archive_days && c.archive_after_game) $("#archive_days").value = "game";
  if ($("#update_check")) $("#update_check").checked = c.update_check;
  $("#watermark_kind").value = c.watermark_image ? "image" : "text";
  $("#watermark_text").value = c.watermark_text || "";
  choose($("#watermark_pos"), c.watermark_pos || "br");
  fillMontage();
  pickedMark = null;
  showWatermarkPreview();
  choose($("#monitor"), c.monitor_auto ? "auto" : c.monitor);
  fillDevices();
  $("#riot_name").value = c.riot_name || "";
  fillSoundApps(c.sound_apps || []);
  for (const [game, list] of [["cs2", c.auto_cs2 || []], ["lol", c.auto_lol || []], ["valorant", c.auto_valorant || []]]) {
    $$(`.chips[data-game="${game}"] .chip-opt`).forEach((b) => b.classList.toggle("on", list.includes(b.dataset.cat)));
  }
  showAutostart();
  $("#game_volume").value = volToFader(c.game_volume);
  $("#sound_volume").value = c.sound_volume ?? 60;
  $("#mic_volume").value = volToFader(c.mic_volume);
  hotkeys.hotkey = c.hotkey;
  hotkeys.hotkey_long = c.hotkey_long;
  hotkeys.hotkey_screenshot = c.hotkey_screenshot;
  hotkeys.hotkey_marker = c.hotkey_marker || "";
  hotkeys.hotkey_replay = c.hotkey_replay || "";
  hotkeys.hotkey_session = c.hotkey_session || "";
  hotkeys.hotkey_stream = c.hotkey_stream || "";
  for (const id of Object.keys(hotkeys)) $(`#${id}`).textContent = hotkeys[id] ? fmtHotkey(hotkeys[id]) : "–";
  themeValue = c.theme;
  state.previewTheme = null;
  applyTheme(themeValue);
  markTheme();
  accentValue = c.accent_color || "";
  bgName = c.background || "";
  bgPath = (state.info && state.info.background_file) || "";
  pickedBg = null;
  $("#background_dim").value = c.background_dim ?? 55;
  $("#background_blur").value = c.background_blur ?? 0;
  state.previewDesign = null;
  showSavedDesign();
  markDesign();
  updateLabels();
  setDirty(false);
}

/** Transition, music and levels of montages (the dialog before a montage changes them too). */
function fillMontage() {
  const c = state.cfg;
  choose($("#montage_transition"), c.montage_transition || "fade");
  $("#montage_music_volume").value = Math.round((c.montage_music_volume ?? 0.5) * 100);
  $("#montage_game_volume").value = Math.round((c.montage_game_volume ?? 0.8) * 100);
  musicName = c.montage_music || "";
  showMusic("set", musicName);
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
  $("#sound_volume-label").textContent = `${$("#sound_volume").value} %`;
  $("#sound_volume").disabled = $("#sound-test").disabled = !$("#sound_feedback").checked;
  $("#montage_music_volume-label").textContent = `${$("#montage_music_volume").value} %`;
  $("#montage_game_volume-label").textContent = `${$("#montage_game_volume").value} %`;
  $("#background_dim-label").textContent = `${$("#background_dim").value} %`;
  $("#background_blur-label").textContent = `${$("#background_blur").value} px`;
  const wmOn = $("#watermark").checked, wmImage = $("#watermark_kind").value === "image";
  $("#wm-text-row").classList.toggle("hidden", wmImage);
  $("#wm-image-row").classList.toggle("hidden", !wmImage);
  for (const id of ["#watermark_kind", "#watermark_text", "#watermark_pos", "#wm-pick"]) $(id).disabled = !wmOn;
  $$("#settings-groups input[type=range]").forEach(paintRange);
  $("#game_audio_device").disabled = !$("#game_audio").checked;
  $("#mic_device").disabled = !$("#mic").checked;
  // Automatic bitrate: show the value it will use, updated live when the frame rate changes.
  const auto = $("#bitrate_auto").checked, br = $("#max_bitrate_mbps");
  br.disabled = auto;
  if (auto) { const m = bitrateMonitor(); br.value = autoBitrate(+$("#fps").value, m.width, m.height); }
  $("#bitrate-row-hint").textContent = auto ? t("h_bitrate_auto") : t("h_bitrate");
  // Memory the buffer needs (same estimate as buffer::estimate_bytes in Rust; it holds at least one clip, see fix_buffer).
  const clip = +$("#clip_seconds").value || 0, long = +$("#clip_seconds_long").value || 0;
  const secs = Math.max(30, parseInt($("#buffer_seconds").value, 10) || 0, clip, long), mbps = Math.min(MAX_MBPS, Math.max(5, +br.value || 0));
  const perSecond = mbps * 1e6 / 8 + 40000, need = perSecond * secs * 1.15;
  const mode = $("#buffer_mode").value, ram = bufferInRam(mode, need);
  const hint = mode === "disk" ? t("h_bm_disk") : mode === "ram" ? t("h_bm_ram", { mb: fmtInt(Math.round(need / 1e6)) })
    : ram !== false ? t("h_bm_auto", { mb: fmtInt(Math.round(need / 1e6)) }) : t("h_bm_auto_big", { mb: fmtInt(Math.round(need / 1e6)) });
  setHint("buffer-mode-row", hint);
  setHint("cost-row", t("cost", { mb: fmtInt(Math.round((perSecond * clip) / 1e6)), s: clip, gb: fmtNum(Math.max(0.1, Math.round(need / 1e8) / 10)) }) +
    (ram === null ? "" : ` ${t(ram ? "cost_ram" : "cost_disk")}`));
  const ownServer = $("#stream_service").value === "custom";
  $("#stream-server-row").classList.toggle("hidden", !ownServer);
  fillStreamQuality();
  setHint("stream-quality-row", t(ownServer ? "h_stream_quality_own" : "h_stream_quality"));
  const twitch = $("#stream_service").value === "twitch";
  for (const id of ["#twitch-row", "#overlay-chat-row", "#overlay-alerts-row"]) $(id).classList.toggle("hidden", !twitch);
  $("#overlay_chat_pos").disabled = !$("#overlay_chat").checked;
  $("#remote-qr").disabled = !($("#remote_enabled").checked && state.cfg && state.cfg.remote_enabled);
  for (const id of ["#away_enabled", "#relay_code"]) $(id).disabled = !$("#remote_enabled").checked;
  $("#away_control").disabled = !($("#remote_enabled").checked && $("#away_enabled").checked);
  const archive = $("#archive_days").value;
  $("#archive_favorites").disabled = archive === "0";
  setHint("archive-row", t(archive === "game" ? "h_archive_game" : "h_archive"));
  $("#audio_source").disabled = !$("#game_audio").checked;
  mixerState();
  $("#mic_denoise").disabled = !$("#mic").checked;
  micHint();
  hotkeyHints();
}
/** Is the buffer kept in memory? Same rule as buffer::use_ram in Rust; null: depends on how much this PC has. */
function bufferInRam(mode, need) {
  if (mode === "disk") return false;
  if (mode === "auto" && need > 4e8) return false;
  const mb = state.info ? state.info.ram_mb : undefined;
  if (mb === undefined) return mode === "ram" ? true : null;
  return !mb || need <= (mb * 1e6) / (mode === "ram" ? 2 : 16);
}
/** Fill in what takes less space. Nothing is saved: the user sees the changes and applies (or discards) them. */
function saveSpace() {
  const m = bitrateMonitor(), auto = autoBitrate(+$("#fps").value, m.width, m.height);
  if ($("#codec").value !== "av1") $("#codec").value = "hevc";
  $("#quality").value = 26;
  // Up to 1080p60 at most 40 Mbit/s, above that 60 % of the automatic value (and never more than that one).
  $("#bitrate_auto").checked = false;
  $("#max_bitrate_mbps").value = Math.min(auto, Math.max(40, Math.round((auto * 0.6) / 5) * 5));
  // (Not the archive: that makes the clips there are already smaller, for good. Who wants it, sets it.)
  updateLabels();
  setDirty(true);
  toast(t("save_space_done"));
}
/** Hotkeys another program has taken, in red (the message names them as they are in the settings). */
function hotkeyHints() {
  if (!state.cfg || !$("#hotkey-row")) return;
  const err = (state.info && state.info.hotkey_error) || "", ids = Object.keys(hotkeys);
  const taken = ids.filter((id) => state.cfg[id] && hotkeys[id] === state.cfg[id] && (err.includes(`„${state.cfg[id]}“`) || err.includes(`“${state.cfg[id]}”`)));
  const known = ids.some((id) => state.cfg[id] && err.includes(state.cfg[id]));
  for (const id of ids) {
    // (F12 alone is not taken by another program: Windows keeps it.)
    const bad = taken.includes(id) ? t(/^f12$/i.test(state.cfg[id].trim()) ? "hotkey_reserved" : "hotkey_taken") : !known && id === "hotkey" ? err : "";
    setHint(`${id}-row`, bad || t(id === "hotkey_screenshot" ? "h_hotkey_shot" : `h_${id}`));
    $(`#${id}-row-hint`).classList.toggle("error", !!bad);
  }
}
/** Microphone row: what is wrong when Windows does not let ClipTool use it. */
function micHint() {
  const box = $("#mic");
  if (!box || !state.info) return;
  const a = state.info.mic_access, bad = box.checked && !!a && a !== "allowed";
  setHint("mic-row", bad ? t(a === "ask" ? "mic_ask_text" : "mic_denied_text") : "");
  $("#mic-row-hint").classList.toggle("error", bad);
}
/** Hint line under the label of the settings row `id` (created if the row has none). */
function setHint(id, text) {
  const rowEl = $(`#${id}`);
  if (!rowEl) return;
  let h = $(`#${id}-hint`);
  if (!h) {
    h = document.createElement("div");
    h.className = "hint";
    h.id = `${id}-hint`;
    rowEl.querySelector(".label").append(h);
  }
  setText(h, text);
}

function setDirty(d) {
  $("#apply").disabled = !d;
  $("#apply-bar").classList.toggle("hidden", !d); // only there when there is something to apply
  $("#revert").classList.toggle("hidden", !d);
  $("#dirty").textContent = d ? t("unsaved") : t("saved_all");
  markNowJobs();
  noteBusy();
}
/** Buttons of the settings that start a job, with the hint of their row. The job goes by the saved settings: while there are
 *  changes that are not applied it waits ("Clean up now" would go by the old limit, "Convert" by the old favorites switch). */
const NOW_JOBS = { "recap-now": "h_recap_now", "archive-now": "h_archive_now", "bestof-now": "h_bestof_now", "cleanup-now": "" };
const nowRunning = new Set();
function markNowJobs() {
  const wait = unsavedSettings();
  for (const [id, hint] of Object.entries(NOW_JOBS)) {
    const b = $(`#${id}`);
    if (!b) continue;
    b.disabled = wait || nowRunning.has(id);
    setHint(`${id}-row`, wait ? t("apply_first") : hint && t(hint));
  }
}
/** The job of such a button: one at a time, and not while changes wait for "Apply". */
async function nowJob(id, work) {
  if (nowRunning.has(id) || unsavedSettings()) return;
  nowRunning.add(id);
  markNowJobs();
  try { await work(); } finally { nowRunning.delete(id); markNowJobs(); }
}

function collect() {
  const n = (id) => parseInt($(`#${id}`).value, 10) || 0;
  const mon = $("#monitor").value;
  return {
    ...state.cfg,
    language: $("#language").value,
    theme: themeValue,
    accent_color: accentValue,
    background: bgName,
    background_dim: n("background_dim"),
    background_blur: n("background_blur"),
    auto_game: $("#auto_game").checked,
    hotkey: hotkeys.hotkey,
    hotkey_long: hotkeys.hotkey_long,
    hotkey_screenshot: hotkeys.hotkey_screenshot,
    hotkey_marker: hotkeys.hotkey_marker,
    hotkey_replay: hotkeys.hotkey_replay,
    hotkey_session: hotkeys.hotkey_session,
    hotkey_stream: hotkeys.hotkey_stream,
    replay_seconds: n("replay_seconds"),
    buffer_mode: $("#buffer_mode").value,
    perf_profile: $("#perf_profile").value,
    hdr_tonemap: $("#hdr_tonemap").checked,
    audio_source: $("#audio_source").value,
    sound_apps: chosenSoundApps(),
    sound_volumes: mixerVolumes(),
    mic_denoise: $("#mic_denoise").value,
    session_auto: $("#session_auto").checked,
    stream_service: $("#stream_service").value,
    stream_server: $("#stream_server").value.trim(),
    stream_key: $("#stream_key").value.trim(),
    stream_height: n("stream_height"),
    stream_fps: n("stream_fps"),
    stream_bitrate_kbps: n("stream_bitrate_kbps"),
    share_host: $("#share_host").value,
    twitch_channel: $("#twitch_channel").value.trim().replace(/^.*twitch\.tv\//i, "").replace(/[^A-Za-z0-9_]/g, ""),
    overlay_chat: $("#overlay_chat").checked,
    overlay_alerts: $("#overlay_alerts").checked,
    overlay_text: $("#overlay_text").value.trim(),
    overlay_chat_pos: $("#overlay_chat_pos").value,
    perf_data: $("#perf_data").checked,
    session_recap: $("#session_recap").checked,
    montage_beats: $("#montage_beats").checked,
    // ("Right after the game" is the shortest time; a longer one set by hand stays.)
    archive_days: $("#archive_days").value !== "game" ? n("archive_days") : (state.cfg.archive_after_game && state.cfg.archive_days) || 1,
    archive_after_game: $("#archive_days").value === "game",
    archive_favorites: $("#archive_favorites").checked,
    remote_enabled: $("#remote_enabled").checked,
    away_enabled: $("#away_enabled").checked,
    away_control: $("#away_control").checked,
    relay_code: $("#relay_code").value.replace(/\s+/g, ""),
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
    // (Automatic: the field shows the computed value, the own one stays for later.)
    max_bitrate_mbps: $("#bitrate_auto").checked ? state.cfg.max_bitrate_mbps : Math.min(MAX_MBPS, Math.max(5, n("max_bitrate_mbps"))),
    draw_mouse: $("#draw_mouse").checked,
    game_audio: $("#game_audio").checked,
    game_audio_device: $("#game_audio_device").value,
    game_volume: faderToVol(n("game_volume")),
    mic: $("#mic").checked,
    mic_device: $("#mic_device").value,
    mic_volume: faderToVol(n("mic_volume")),
    separate_tracks: $("#separate_tracks").checked,
    start_buffer_on_launch: $("#start_buffer_on_launch").checked,
    sound_feedback: $("#sound_feedback").checked,
    sound_volume: n("sound_volume"),
    overlay: $("#overlay").checked,
    windows_notices: $("#windows_notices").checked,
    auto_clips: $("#auto_clips").checked,
    auto_cs2: $$('.chips[data-game="cs2"] .chip-opt.on').map((b) => b.dataset.cat),
    auto_lol: $$('.chips[data-game="lol"] .chip-opt.on').map((b) => b.dataset.cat),
    auto_valorant: $$('.chips[data-game="valorant"] .chip-opt.on').map((b) => b.dataset.cat),
    riot_name: $("#riot_name").value.split("#")[0].trim(),
    discord_webhook: $("#discord_webhook").value.trim(),
    cleanup_days: n("cleanup_days"),
    cleanup_max_gb: n("cleanup_max_gb"),
    bestof_weekly: $("#bestof_weekly").checked,
    update_check: $("#update_check") ? $("#update_check").checked : state.cfg.update_check,
    watermark: $("#watermark").checked,
    watermark_image: $("#watermark_kind").value === "image",
    watermark_text: $("#watermark_text").value.trim(),
    watermark_pos: $("#watermark_pos").value,
    montage_transition: $("#montage_transition").value,
    montage_music: musicName,
    montage_music_volume: n("montage_music_volume") / 100,
    montage_game_volume: n("montage_game_volume") / 100,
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
    if (v && !closeModal && state.view === "settings") confirmUpdate(800); // (elsewhere the box in the sidebar says it)
  } catch (e) {
    out.textContent = t("upd_failed", { e });
  }
  btn.disabled = false;
}

async function applySettings() {
  const cfg = collect();
  let autostart = $("#autostart") && autostartSaved !== null ? $("#autostart").checked : autostartSaved;
  try {
    if (autostart === null) autostart = await run("get_autostart");
    if (pickedMark) {
      const p = await uploadFile("store_watermark", pickedMark.file);
      if (p == null) return;
      if (state.info) state.info.watermark_file = p;
    }
    if (pickedBg === "remove") {
      bgName = bgPath = "";
      pickedBg = null;
    } else if (pickedBg) {
      const r = await uploadFile("store_background", pickedBg.file);
      if (r == null) return;
      [bgName, bgPath] = r;
      pickedBg = null; // (stored: a second "Apply" after an error sends it again only by name)
    }
    cfg.background = bgName;
    await run("apply_settings", { cfg, autostart });
  } catch { return; }
  state.cfg = await invoke("get_config");
  autostartSaved = autostart;
  await refreshInfo();           // picks up language and theme
  const scroll = $(".settings-scroll").scrollTop, search = $("#set-search").value;
  buildSettings();
  fillSettings();
  if (search) { $("#set-search").value = search; findSettings(); }
  $(".settings-scroll").scrollTop = scroll;
  loadClips();                   // dates and "other" group in the new language
  // Applying has registered the hotkeys: whether that worked counts more than that the settings are saved.
  if (state.info.hotkey_error) toast(state.info.hotkey_error, { error: true }); else toast(t("settings_saved"));
}
/** One at a time: a double click would save, and send the watermark, twice. */
let applying = false;
$("#apply").onclick = async () => {
  if (applying) return;
  applying = true;
  try { await applySettings(); } finally { applying = false; }
};
$("#revert").onclick = fillSettings;

/** The hotkey field that waits for a key: { id, onKey }. Meanwhile no hotkey works. */
let capture = null;
let captureCalls = Promise.resolve();
/** (One call after the other: the last one decides whether the hotkeys work.) */
const hotkeysOff = (active) => (captureCalls = captureCalls.then(() => invoke("hotkey_capture", { active })).catch(() => {}));
const showHotkey = (id) => { const btn = $(`#${id}`); btn.classList.remove("capturing"); btn.textContent = hotkeys[id] ? fmtHotkey(hotkeys[id]) : "–"; };
/** No key any more: the field shows what is set and the hotkeys work again. */
function cancelCapture() {
  if (!capture) return;
  const { id, onKey } = capture;
  capture = null;
  document.removeEventListener("keydown", onKey, true);
  if ($(`#${id}`)) showHotkey(id);
  hotkeysOff(false);
}
document.addEventListener("pointerdown", (e) => capture && !e.target.closest(`#${capture.id}`) && cancelCapture(), true);

function captureHotkey(id) {
  cancelCapture();
  const btn = $(`#${id}`);
  btn.classList.add("capturing");
  btn.textContent = t("hotkey_press");
  hotkeysOff(true);
  const named = { " ": "space", pageup: "pageup", pagedown: "pagedown", home: "home", end: "end", insert: "insert",
    delete: "delete", printscreen: "print", pause: "pause", scrolllock: "scrolllock", arrowleft: "left",
    arrowright: "right", arrowup: "up", arrowdown: "down" };
  const numpadCodes = { NumpadAdd: "numadd", NumpadSubtract: "numsub", NumpadMultiply: "nummul",
    NumpadDivide: "numdiv", NumpadDecimal: "numdec", NumpadComma: "numdec", NumpadEnter: "numenter" };
  const onKey = (e) => {
    e.preventDefault();
    e.stopPropagation();
    const k = e.key.toLowerCase();
    if (["shift", "control", "alt", "meta", "altgraph"].includes(k)) return;
    let name = null;
    if (k === "escape") name = "";
    else if (k === "backspace") name = "-"; // no hotkey for this action
    // Numpad by physical key (e.code), so it works the same with NumLock on or off.
    else if (/^Numpad\d$/.test(e.code)) name = "num" + e.code.slice(6);
    else if (numpadCodes[e.code]) name = numpadCodes[e.code];
    else if (/^f([1-9]|1\d|2[0-4])$/.test(k)) name = k;
    else if (/^Key[A-Z]$/.test(e.code)) name = e.code.slice(3).toLowerCase();
    else if (/^Digit\d$/.test(e.code)) name = e.code.slice(5);
    else if (named[k]) name = named[k];
    if (name === null) return;
    if (name) {
      const mods = [e.ctrlKey && "ctrl", e.altKey && "alt", e.shiftKey && "shift", e.metaKey && "win"].filter(Boolean);
      const combo = name === "-" ? "" : [...mods, name].join("+");
      if (combo !== hotkeys[id]) { hotkeys[id] = combo; setDirty(true); }
    }
    cancelCapture();
    hotkeyHints();
  };
  capture = { id, onKey };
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

// ------------------------------------------------------------------- 2.7
const TRANSITIONS = ["fade", "fadewhite", "zoomin", "slideleft", "circleopen", "mix", "cut"];
const transitionSelect = (id) => sel(id, TRANSITIONS.map((v) => [v, t("tr_" + v)]));
const fmtInt = (n) => format("number").format(Number(n));

/** File picker for the montage music; settings ("set") and montage dialog ("mt") have their own. */
function musicPicker(p) {
  return `<div class="pick"><span class="pick-name" id="${p}-music-name"></span>` +
    `<button class="ghost" id="${p}-music-pick">${esc(t("music_pick"))}</button>` +
    `<button class="icon-btn" id="${p}-music-del" title="${esc(t("music_remove"))}"><i>&#xE711;</i></button>` +
    `<input type="file" id="${p}-music-file" class="hidden" accept=".mp3,.m4a,.aac,.wav,.ogg,.opus,.flac"></div>`;
}
function showMusic(p, name) {
  const label = $(`#${p}-music-name`);
  if (!label) return;
  label.textContent = name || t("music_none");
  label.title = name || "";
  label.classList.toggle("muted", !name);
  $(`#${p}-music-del`).classList.toggle("hidden", !name);
}
/** `onError(text)`: show upload errors there instead of a dialog (needed inside a dialog). */
function wireMusic(p, get, set, onError = null) {
  $(`#${p}-music-pick`).onclick = () => $(`#${p}-music-file`).click();
  $(`#${p}-music-del`).onclick = () => { set(""); showMusic(p, ""); };
  $(`#${p}-music-file`).onchange = async (e) => {
    const f = e.target.files[0];
    e.target.value = "";
    if (!f) return;
    const name = await uploadFile("store_music", f, onError);
    if (name == null) return;
    set(name);
    showMusic(p, name);
  };
  showMusic(p, get());
}

/** Send a picked file to Rust as raw bytes (its name in a header). Returns the result or null.
 *  Errors go to `onError(text)` if given, else into a dialog. */
/** The most each command takes (as in main.rs). Asked before the file is read: it is read whole into memory. */
const UPLOAD_MAX = { store_sticker: 20e6, store_sound: 50e6, store_music: 200e6, store_watermark: 20e6, store_background: 40e6 };
/** Commands that keep the first picture of what they get. */
const PICTURE_CMDS = new Set(["store_sticker", "store_watermark", "store_background"]);
/** A moving WebP as its first picture, a PNG (the FFmpeg that ClipTool ships reads no moving WebP). Anything
 *  else, and a WebP the page cannot read either, as it is. */
async function stillPicture(file) {
  if (!/\.webp$/i.test(file.name)) return file;
  const h = new Uint8Array(await file.slice(0, 21).arrayBuffer());
  const tag = (i) => String.fromCharCode(...h.subarray(i, i + 4));
  // RIFF....WEBPVP8X, then the size of that part and its flags: 2 = moving.
  if (h.length < 21 || tag(0) !== "RIFF" || tag(8) !== "WEBP" || tag(12) !== "VP8X" || !(h[20] & 2)) return file;
  try {
    const bmp = await createImageBitmap(file);
    const c = document.createElement("canvas");
    c.width = bmp.width;
    c.height = bmp.height;
    c.getContext("2d").drawImage(bmp, 0, 0);
    bmp.close();
    const png = await new Promise((done) => c.toBlob(done, "image/png"));
    return png ? new File([png], file.name.replace(/\.webp$/i, ".png"), { type: "image/png" }) : file;
  } catch {
    return file;
  }
}
async function uploadFile(cmd, file, onError = null) {
  if (onError) onError("");
  if (file.size > (UPLOAD_MAX[cmd] ?? Infinity)) {
    const m = t("file_too_big", { mb: Math.round(UPLOAD_MAX[cmd] / 1e6) });
    if (onError) onError(m);
    else toast(m, { error: true });
    return null;
  }
  const job = working(t("upload_busy"));
  try {
    return await holdPage(async () => {
      const f = PICTURE_CMDS.has(cmd) ? await stillPicture(file) : file;
      const data = new Uint8Array(await f.arrayBuffer());
      return invoke(cmd, data, { headers: { "x-name": encodeURIComponent(f.name) } });
    });
  } catch (e) {
    job.end();
    if (onError) onError(String(e));
    else await modal({ title: t("error"), body: String(e), cancel: null });
    return null;
  } finally { job.end(); }
}

function showWatermarkPreview() {
  const img = $("#wm-preview"), file = state.info && state.info.watermark_file;
  if (!img) return;
  img.classList.toggle("hidden", !file && !pickedMark);
  $("#wm-none").classList.toggle("hidden", !!file || !!pickedMark);
  if (pickedMark) img.src = pickedMark.url;
  else if (file) img.src = `${fileUrl(file)}?t=${Date.now()}`;
}

/** Transition and music before a montage; the choice is saved for the next one and the best-of. */
async function montageDialog(n) {
  if (closeModal) return false;
  if (!state.cfg) state.cfg = await run("get_config").catch(() => null);
  const c = state.cfg;
  if (!c || closeModal) return false; // (another dialog may have come meanwhile)
  let chosen = c.montage_music || "";
  const box = document.createElement("div");
  box.className = "fx-form montage-form";
  box.innerHTML = `<p class="muted">${esc(t("montage_clips", { n }))}</p>
    <div class="form-row"><span>${esc(t("s_transition"))}</span>${transitionSelect("mt-transition")}</div>
    <div class="form-row"><span>${esc(t("s_music"))}</span>${musicPicker("mt")}</div>
    <div class="form-row"><span>${esc(t("s_music_vol"))}</span><input type="range" id="mt-mvol" min="0" max="100" step="5"><b class="range-v"></b></div>
    <div class="form-row"><span>${esc(t("s_game_vol"))}</span><input type="range" id="mt-gvol" min="0" max="100" step="5"><b class="range-v"></b></div>
    <div class="form-error hidden" id="mt-error"></div>
    <div class="hint">${esc(t("h_music"))}</div>`;
  const shown = modal({ title: t("montage_title"), body: box, ok: t("montage_ok") });
  const showError = (text) => { const el = box.querySelector("#mt-error"); el.textContent = text; el.classList.toggle("hidden", !text); };
  choose(box.querySelector("#mt-transition"), c.montage_transition || "fade");
  const mv = box.querySelector("#mt-mvol"), gv = box.querySelector("#mt-gvol");
  mv.value = Math.round((c.montage_music_volume ?? 0.5) * 100);
  gv.value = Math.round((c.montage_game_volume ?? 0.8) * 100);
  const upd = () => {
    for (const el of [mv, gv]) { paintRange(el); el.nextElementSibling.textContent = `${el.value} %`; }
    mv.disabled = gv.disabled = !chosen;
  };
  mv.oninput = gv.oninput = upd;
  wireMusic("mt", () => chosen, (v) => { chosen = v; upd(); }, showError);
  upd();
  if (!(await shown)) return false;
  try {
    state.cfg = await run("save_montage_options", {
      transition: box.querySelector("#mt-transition").value, music: chosen, musicVolume: mv.value / 100, gameVolume: gv.value / 100 });
  } catch { return false; }
  // The settings show the new choice (otherwise the next "Apply" would take it back); unsaved edits stay.
  if ($("#language")) { fillMontage(); updateLabels(); }
  return true;
}

// --- markers and loud moments on the timeline
const hl = { list: [], path: null };
function drawMarks() {
  const box = $("#tl-marks");
  if (!tl.dur || state.view !== "player") return box.replaceChildren();
  const c = findClip(state.current || "");
  const marks = (c.markers || []).filter((m) => m <= tl.dur + 0.05);
  box.replaceChildren(
    ...hl.list.map((m, i) => {
      const d = document.createElement("div");
      d.className = "hl";
      Object.assign(d.style, { left: `${(100 * m.start) / tl.dur}%`, width: `${(100 * (m.end - m.start)) / tl.dur}%` });
      d.title = t("hl_item", { a: fmtTime(m.start), b: fmtTime(m.end), db: Math.round(m.score) });
      return d; // only shows the range: clicks go through to the timeline
    }),
    ...marks.map((m) => {
      const d = document.createElement("div");
      d.className = "mk";
      d.style.left = `${(100 * Math.min(m, tl.dur)) / tl.dur}%`;
      d.title = t("marker_tip", { t: fmtTime(m) });
      d.onpointerdown = (e) => { e.stopPropagation(); seekTo(m); };
      return d;
    }));
}
function pickHighlight(i) {
  const m = hl.list[i];
  if (!m) return;
  setRange(m.start, m.end);
  seekTo(m.start);
  video.play().catch(() => {});
  toast(t("hl_pick_hint"));
}
/** Next (dir 1) or previous (dir -1) marker or loud moment. */
function jumpMarker(dir) {
  const c = findClip(state.current || "");
  const list = [...(c.markers || []), ...hl.list.map((m) => m.start)].sort((a, b) => a - b);
  const at = now();
  const next = dir > 0 ? list.find((m) => m > at + 0.3) : [...list].reverse().find((m) => m < at - 0.3);
  if (next != null) seekTo(next);
}
function highlightMenu() {
  const r = $("#hl-btn").getBoundingClientRect();
  popMenu(r.left, r.bottom + 4, hl.list.map((m, i) => [String(i), "&#xE945;",
    t("hl_item", { a: fmtTime(m.start), b: fmtTime(m.end), db: Math.round(m.score) })]), (a) => pickHighlight(+a));
}
$("#hl-btn").onclick = async (ev) => {
  const path = state.current;
  if (!path) return;
  // Already searched in this clip: just show the list again.
  if (hl.path === path && hl.list.length) { ev.stopPropagation(); return highlightMenu(); }
  const btn = $("#hl-btn");
  btn.disabled = true;
  const job = working(t("hl_busy"));
  const list = await run("find_highlights", { path }, job).catch(() => null);
  job.end();
  btn.disabled = false;
  if (list === null || place() !== `player|${path}`) return;
  hl.list = list;
  hl.path = path;
  drawMarks();
  if (!list.length) return toast(t("hl_none"));
  toast(t(list.length === 1 ? "hl_found_one" : "hl_found", { n: list.length }));
  highlightMenu();
};

// --- editor: own levels for game and voice, automatic subtitles
$("#fx-audio").onclick = async () => {
  if (fx.tracks < 3) return;
  const cur = fx.audio || { game: 1, mic: 1, voice: 1 };
  const three = fx.tracks >= 4; // game, microphone and voice chat on their own tracks
  const box = document.createElement("div");
  box.className = "fx-form mix-form";
  box.innerHTML = `<div class="form-row"><span>${esc(t("mix_game"))}</span><input type="range" min="0" max="200" step="5" class="mix-game"><b class="range-v"></b></div>
    <div class="form-row"><span>${esc(t("mix_mic"))}</span><input type="range" min="0" max="200" step="5" class="mix-mic"><b class="range-v"></b></div>
    ${three ? `<div class="form-row"><span>${esc(t("mix_voice"))}</span><input type="range" min="0" max="200" step="5" class="mix-voice"><b class="range-v"></b></div>` : ""}
    <div class="hint">${esc(t("mix_hint"))}</div>`;
  const g = box.querySelector(".mix-game"), m = box.querySelector(".mix-mic"), vc = box.querySelector(".mix-voice");
  const sliders = [g, m, vc].filter(Boolean);
  g.value = Math.round(cur.game * 100);
  m.value = Math.round(cur.mic * 100);
  if (vc) vc.value = Math.round((cur.voice ?? 1) * 100);
  const upd = () => { for (const el of sliders) { paintRange(el); el.nextElementSibling.textContent = `${el.value} %`; } };
  for (const el of sliders) el.oninput = upd;
  upd();
  if (!(await modal({ title: t("mix_title"), body: box, ok: t("ok") }))) return;
  const v = { game: g.value / 100, mic: m.value / 100, voice: vc ? vc.value / 100 : 1 };
  fx.audio = v.game === 1 && v.mic === 1 && v.voice === 1 ? null : v;
  drawFx();
};

/** Spoken language for the subtitles: the app's language first, or let the recogniser decide. */
$("#fx-autosub").onclick = (ev) => {
  ev.stopPropagation();
  const r = ev.currentTarget.getBoundingClientRect();
  const langs = state.lang === "en" ? ["en", "de"] : ["de", "en"];
  popMenu(r.left, r.bottom + 4, [...langs.map((l) => [l, "&#xE775;", t("as_lang_" + l)]), ["auto", "&#xE774;", t("as_lang_auto")]],
    (lang) => autoSubtitles(lang));
};
async function autoSubtitles(lang) {
  const path = state.current;
  if (!path) return;
  const btn = $("#fx-autosub");
  if (!(await invoke("subtitle_model_ready"))) {
    if (!(await modal({ title: t("as_model_title"), body: t("as_model_body"), ok: t("as_model_ok") }))) return;
    btn.disabled = true;
    const load = working(t("as_loading", { p: 0 }));
    const stop = await T.event.listen("model-progress", (e) => load.set(t("as_loading", { p: e.payload })));
    const ok = await run("download_subtitle_model", {}, load).then(() => true, () => false);
    load.end();
    stop();
    btn.disabled = false;
    if (!ok) return;
  }
  btn.disabled = true;
  const job = working(t("as_working"));
  const srt = await run("auto_subtitles", { path, lang }, job).catch(() => null);
  job.end();
  btn.disabled = false;
  if (srt === null || place() !== `player|${path}`) return;
  const subs = parseSrt(srt).filter((s) => s.start < tl.dur).map((s) => ({ ...s, end: Math.min(s.end, tl.dur) }));
  if (!subs.length) return toast(t("as_none"));
  fx.list.push(...subs);
  drawFx();
  toast(t(subs.length === 1 ? "as_done_one" : "as_done", { n: subs.length }));
}

// --- statistics
/** Round up to 1, 2 or 5 times a power of ten (axis top). */
function niceMax(v) {
  const p = Math.pow(10, Math.floor(Math.log10(Math.max(1, v))));
  return [1, 2, 5, 10].map((k) => k * p).find((x) => x >= v);
}
function killChips(k) {
  return [["Ace", k.ace], ["4K", k.k4], ["3K", k.k3], ["Knife", k.knife]].filter(([, n]) => n)
    .map(([l, n]) => `<span class="tag">${l} ${fmtInt(n)}</span>`).join("");
}
async function loadStats() {
  const body = $("#stats-body");
  let s;
  try { s = await invoke("get_stats"); } catch (e) { setHtml(body, esc(e)); return; }
  if (state.view !== "stats") return;
  $("#stats-sub").textContent = t("st_updated", { t: format("time").format(new Date()) });
  if (!s.clips && !s.screenshots) {
    setHtml(body, `<div class="stats-empty"><div class="empty-icon"><i>&#xE9D2;</i></div><p>${esc(t("st_empty"))}</p></div>`);
    return;
  }
  const tile = (label, value, sub, cls = "") =>
    `<div class="tile ${cls}"><div class="tile-label">${esc(label)}</div><div class="tile-value">${value}</div><div class="tile-sub">${esc(sub)}</div></div>`;
  const delta = s.this_week - s.last_week;
  const tiles = `<div class="tiles">${
    tile(t("st_clips"), fmtInt(s.clips), t("st_minutes", { m: fmtInt(Math.round(s.minutes)) }))}${
    tile(t("st_week"), fmtInt(s.this_week), delta > 0 ? t("st_delta_up", { n: delta }) : delta < 0 ? t("st_delta_down", { n: -delta }) : t("st_delta_same"), delta > 0 ? "up" : "")}${
    tile(t("st_kills"), fmtInt(s.kills.ace + s.kills.k4), t("st_kills_sub", { k3: fmtInt(s.kills.k3), kn: fmtInt(s.kills.knife) }))}${
    tile(t("st_storage"), esc(fmtSize(s.size)), t("st_storage_sub", { s: fmtInt(s.screenshots), f: fmtInt(s.favorites) }))}</div>`;
  const top = niceMax(Math.max(1, ...s.weeks.map((w) => w.clips)));
  const grid = [top, top / 2, 0].map((v) => `<div class="grid-line"><span>${fmtInt(v)}</span></div>`).join("");
  const bars = s.weeks.map((w, i) => {
    const now = i === s.weeks.length - 1;
    const label = t("st_bar", { w: w.week, n: w.clips });
    return `<div class="bar-col${now ? " now" : ""}" aria-label="${esc(label)}"><div class="bar-tip">${esc(label)}</div>` +
      `<div class="bar-area"><div class="bar" style="height:${(100 * w.clips) / top}%">${now && w.clips ? `<b>${fmtInt(w.clips)}</b>` : ""}</div></div>` +
      `<div class="bar-x">${esc(t("st_week_label", { w: w.week }))}</div></div>`;
  }).join("");
  const chart = `<section class="card chart-card"><div class="card-head"><h2>${esc(t("st_weeks"))}</h2><span class="muted">${esc(t("st_weeks_sub"))}</span></div>` +
    `<div class="chart"><div class="grid-lines">${grid}</div><div class="bars">${bars}</div></div></section>`;
  const b = s.best;
  const clip = b && state.clips.find((c) => c.path === b.path);
  const thumb = clip && clip.thumb ? `style="background-image:url('${fileUrl(clip.thumb)}')"` : "";
  const best = `<section class="card best-card"><div class="card-head"><h2>${esc(t("st_best"))}</h2></div>${b
    ? `<div class="best"><div class="best-thumb" ${thumb}></div><div class="best-title">${esc(b.title || t("other_game"))}</div>` +
      `<div class="muted">${esc(niceDate(b.date))} · ${esc(t("st_score", { s: b.score }))}</div>` +
      `<button class="primary" id="best-play"><i>&#xE768;</i><span>${esc(t("st_play"))}</span></button></div>`
    : `<p class="muted best-none">${esc(t("st_best_none"))}</p>`}</section>`;
  const gmax = Math.max(1, ...s.games.map((g) => g.clips));
  const games = `<section class="card games-card"><div class="card-head"><h2>${esc(t("st_games"))}</h2></div>${s.games.slice(0, 10).map((g) =>
    `<div class="g-row"><div class="g-name">${esc(gameName(g.game))}</div>` +
    `<div class="g-bar"><span style="width:${(100 * g.clips) / gmax}%"></span></div>` +
    `<div class="g-num">${esc(t(g.clips === 1 ? "st_n_clip" : "st_n_clips", { n: fmtInt(g.clips) }))}</div>` +
    `<div class="g-kills">${killChips(g.kills)}</div><div class="g-size">${esc(fmtSize(g.size))}</div></div>`).join("")}</section>`;
  setHtml(body, `${tiles}<div class="stats-grid">${chart}${best}</div>${games}`);
  if (b) $("#best-play").onclick = () => openClip(b.path);
}

// ------------------------------------------------------------------- 2.8
Object.assign(STR.de, {
  q_session: "Session", q_session_tip: "Ganze Session aufnehmen – bis du wieder klickst",
  q_stream: "Live", q_stream_tip: "Live-Stream zu Twitch, YouTube oder einem eigenen Server",
  q_replay: "Replay", q_replay_tip: "Die letzten Sekunden klein über dem Spiel abspielen",
  q_session_on: "Session läuft – klicken zum Beenden", q_stream_on: "Du bist live – klicken zum Beenden",
  session_saving: "Session wird gespeichert …", stream_starting: "Geht live …",
  buffer_ram_tip: "Puffer im Arbeitsspeicher: {mb} MB",
  fx_speed: "Tempo", fx_speed_tip: "Langsamer oder schneller, auf Wunsch mit weicher Rampe", fx_fast: "Schneller",
  fx_ramp: "mit Rampe", fx_ramp_short: "Rampe", fx_ramp_on: "Weiche Rampe an", fx_ramp_off: "Weiche Rampe aus",
  fx_reverse: "Rückwärts", fx_reverse_tip: "Den Bereich rückwärts abspielen (höchstens 10 s)",
  fx_reverse_cut: "Rückwärts geht höchstens 10 Sekunden lang – der Bereich wurde gekürzt.",
  fx_reverse_note: "Die Vorschau spielt vorwärts; gespeichert wird rückwärts.",
  fx_sticker: "Sticker", fx_sticker_tip: "Emoji oder eigenes Bild aufs Video legen", fx_sticker_title: "Sticker einfügen",
  fx_sticker_own: "Eigenes Bild …", fx_sticker_mine: "Deine Sticker", fx_sticker_emoji: "Emojis",
  fx_sticker_hint: "Im Video mit der Maus an die richtige Stelle ziehen.", fx_sticker_delete: "Sticker löschen",
  fx_sound: "Sound", fx_sound_tip: "Sound-Effekt an der aktuellen Stelle einfügen", fx_sound_own: "Eigener Sound …",
  fx_hear: "Anhören", fx_louder: "Lauter", fx_quieter: "Leiser",
  sfx_hit: "Hitmarker", sfx_airhorn: "Airhorn", sfx_boom: "Boom", sfx_whoosh: "Whoosh", sfx_ding: "Ding",
  mix_voice: "Apps (Discord …)", mix_label3: "Ton: Spiel {g} % · Stimme {m} % · Apps {v} %",
  share_btn: "Link", share_tip: "Hochladen und Link kopieren – zum Teilen in Discord, WhatsApp …",
  share_menu: "Link zum Teilen erstellen",
  share_first_title: "Clip öffentlich hochladen?",
  share_first_body: "Der Clip wird zu {host} hochgeladen. Jeder mit dem Link kann ihn ansehen. Es wird kein Konto gebraucht.",
  share_first_ok: "Hochladen", share_preparing: "Bereite den Clip vor …", share_uploading: "Lade hoch … {p} %",
  share_done_title: "Link kopiert", share_done_body: "Der Link ist in der Zwischenablage – einfach mit Strg+V einfügen.",
  share_open: "Im Browser öffnen", share_copy: "Nochmal kopieren", share_copied: "Link kopiert",
  host_litterbox: "Litterbox – wird nach 72 Stunden gelöscht", host_catbox: "Catbox – bleibt online (bis 200 MB)",
  host_litterbox_short: "Litterbox (72 Stunden)", host_catbox_short: "Catbox (dauerhaft)",
  s_share_host: "Teilen-Links", h_share_host: "Wohin „Link“ den Clip hochlädt",
  s_hotkey_replay: "Sofort-Replay", h_hotkey_replay: "Spielt die letzten Sekunden klein über dem Spiel ab; nochmal drücken schließt",
  s_replay_len: "Replay-Länge",
  s_buffer_mode: "Puffer-Speicher", bm_auto: "Automatisch", bm_ram: "Arbeitsspeicher (RAM)", bm_disk: "Festplatte / SSD",
  h_bm_auto: "Im RAM, solange er reicht (gerade ca. {mb} MB) – schont die SSD",
  h_bm_auto_big: "Ca. {mb} MB sind zu viel fürs RAM – der Puffer liegt auf der SSD",
  h_bm_ram: "Braucht ca. {mb} MB Arbeitsspeicher, schreibt nichts auf die SSD", h_bm_disk: "Kleine Dateien im Puffer-Ordner",
  g_session: "Sessions", s_hotkey_session: "Session-Aufnahme", h_hotkey_session: "Startet und beendet die Aufnahme der ganzen Session",
  s_session_auto: "Spiele komplett aufnehmen", h_session_auto: "Nimmt jede Spiel-Session ganz auf, zusätzlich zu den Clips",
  s_perf: "Leistungsprofil", h_perf: "Wie viel Rechenzeit der Encoder bekommt",
  perf_performance: "Leistung – meiste FPS im Spiel", perf_balanced: "Ausgewogen", perf_quality: "Qualität – schönstes Bild",
  s_hdr: "HDR richtig aufnehmen", h_hdr: "Bei HDR-Bildschirmen: Farben werden umgerechnet, damit Clips überall richtig aussehen",
  s_audio_source: "Tonquelle", h_audio_source: "Mit „Spiel und ausgewählte Apps“ bestimmst du darunter, welche Programme mit in den Clip kommen",
  g_mixer: "Mixer", s_mixer: "Apps im Clip und Lautstärke",
  h_mixer: "Mit den Reglern stellst du ein, wie laut Spiel, Mikrofon und jede App im Clip sind. Der Lautsprecher-Knopf nimmt eine Quelle ganz heraus. Ohne erkanntes Spiel ist alles drin, was du hörst.",
  h_mixer_all: "Bei „Alles, was du hörst“ ist jede App im Clip, so laut wie das Spiel.",
  mx_game: "Spiel", mx_in: "Im Clip", mx_out: "Stumm", mx_take_out: "Aus dem Clip nehmen", mx_take_in: "In den Clip nehmen",
  mx_add: "App hinzufügen", mx_cap_main: "Spiel und Mikrofon", mx_cap_apps: "Apps", mx_volume_of: "Lautstärke: {n}", mx_reset: "Doppelklick: zurück auf 0 dB",
  mx_note: "Den Pegel des Mikrofons zeigt der Mixer, während ClipTool aufnimmt.",
  as_apps: "Spiel und ausgewählte Apps", as_system: "Alles, was du hörst",
  s_denoise: "Rauschfilter", h_denoise: "Filtert Lüfter, Tastatur und Rauschen aus dem Mikrofon",
  dn_off: "Aus", dn_normal: "Normal", dn_strong: "Stark",
  h_tracks3: "Spiel, Mikrofon und Apps zusätzlich einzeln, zum Nachbearbeiten",
  g_stream: "Live-Stream", s_stream_service: "Dienst", stream_custom: "Eigener Server",
  s_stream_server: "Server", h_stream_server: "RTMP-Adresse deines Servers",
  s_stream_key: "Stream-Schlüssel", h_stream_key: "Aus dem Dashboard von Twitch bzw. YouTube Studio – gib ihn niemandem",
  stream_key_show: "Schlüssel zeigen", s_stream_quality: "Stream-Qualität", h_stream_quality: "Auflösung, Bildrate und Bitrate. Twitch nimmt bis etwa 8 Mbit/s, YouTube bis 50 Mbit/s", h_stream_quality_own: "Höchstens so viel, wie das Spiel (Auflösung) und die Aufnahme (FPS) haben. Grafikkarte, Leitung und Server müssen mithalten",
  s_hotkey_stream: "Live gehen", h_hotkey_stream: "Startet und beendet den Live-Stream",
});
Object.assign(STR.en, {
  q_session: "Session", q_session_tip: "Record the whole session – until you click again",
  q_stream: "Live", q_stream_tip: "Live stream to Twitch, YouTube or your own server",
  q_replay: "Replay", q_replay_tip: "Play the last seconds in a small box over the game",
  q_session_on: "Session recording – click to stop", q_stream_on: "You are live – click to end",
  session_saving: "Saving the session …", stream_starting: "Going live …",
  buffer_ram_tip: "Buffer in memory: {mb} MB",
  fx_speed: "Speed", fx_speed_tip: "Slower or faster, with a smooth ramp if you like", fx_fast: "Faster",
  fx_ramp: "with ramp", fx_ramp_short: "ramp", fx_ramp_on: "Smooth ramp on", fx_ramp_off: "Smooth ramp off",
  fx_reverse: "Reverse", fx_reverse_tip: "Play the range backwards (at most 10 s)",
  fx_reverse_cut: "Reverse works for at most 10 seconds – the range was shortened.",
  fx_reverse_note: "The preview plays forwards; it is saved backwards.",
  fx_sticker: "Sticker", fx_sticker_tip: "Put an emoji or your own picture on the video", fx_sticker_title: "Add sticker",
  fx_sticker_own: "Own picture …", fx_sticker_mine: "Your stickers", fx_sticker_emoji: "Emojis",
  fx_sticker_hint: "Drag it to the right place in the video.", fx_sticker_delete: "Delete sticker",
  fx_sound: "Sound", fx_sound_tip: "Add a sound effect at the current position", fx_sound_own: "Own sound …",
  fx_hear: "Listen", fx_louder: "Louder", fx_quieter: "Quieter",
  sfx_hit: "Hitmarker", sfx_airhorn: "Airhorn", sfx_boom: "Boom", sfx_whoosh: "Whoosh", sfx_ding: "Ding",
  mix_voice: "Apps (Discord …)", mix_label3: "Sound: game {g} % · voice {m} % · apps {v} %",
  share_btn: "Link", share_tip: "Upload and copy a link – to share in Discord, WhatsApp …",
  share_menu: "Create a share link",
  share_first_title: "Upload the clip publicly?",
  share_first_body: "The clip is uploaded to {host}. Anyone with the link can watch it. No account is needed.",
  share_first_ok: "Upload", share_preparing: "Getting the clip ready …", share_uploading: "Uploading … {p} %",
  share_done_title: "Link copied", share_done_body: "The link is on the clipboard – just paste it with Ctrl+V.",
  share_open: "Open in browser", share_copy: "Copy again", share_copied: "Link copied",
  host_litterbox: "Litterbox – deleted after 72 hours", host_catbox: "Catbox – stays online (up to 200 MB)",
  host_litterbox_short: "Litterbox (72 hours)", host_catbox_short: "Catbox (permanent)",
  s_share_host: "Share links", h_share_host: "Where “Link” uploads the clip",
  s_hotkey_replay: "Instant replay", h_hotkey_replay: "Plays the last seconds in a small box over the game; press again to close",
  s_replay_len: "Replay length",
  s_buffer_mode: "Buffer storage", bm_auto: "Automatic", bm_ram: "Memory (RAM)", bm_disk: "Hard drive / SSD",
  h_bm_auto: "In RAM while it fits (about {mb} MB now) – spares the SSD",
  h_bm_auto_big: "About {mb} MB is too much for RAM – the buffer goes to the SSD",
  h_bm_ram: "Needs about {mb} MB of memory, writes nothing to the SSD", h_bm_disk: "Small files in the buffer folder",
  g_session: "Sessions", s_hotkey_session: "Session recording", h_hotkey_session: "Starts and stops recording the whole session",
  s_session_auto: "Record whole games", h_session_auto: "Records every game session in full, on top of the clips",
  s_perf: "Performance profile", h_perf: "How much computing time the encoder gets",
  perf_performance: "Performance – most FPS in game", perf_balanced: "Balanced", perf_quality: "Quality – best picture",
  s_hdr: "Record HDR correctly", h_hdr: "HDR screens: colors are converted so clips look right everywhere",
  s_audio_source: "Sound source", h_audio_source: "With “Game and chosen apps” you choose below which programs are in the clip",
  g_mixer: "Mixer", s_mixer: "Apps in the clip and volume",
  h_mixer: "The faders set how loud the game, the microphone and each app are in the clip. The speaker button takes a source out completely. Without a detected game, everything you hear is in it.",
  h_mixer_all: "With “Everything you hear”, every app is in the clip, as loud as the game.",
  mx_game: "Game", mx_in: "In clip", mx_out: "Muted", mx_take_out: "Take out of the clip", mx_take_in: "Put into the clip",
  mx_add: "Add app", mx_cap_main: "Game and microphone", mx_cap_apps: "Apps", mx_volume_of: "Volume: {n}", mx_reset: "Double-click: back to 0 dB",
  mx_note: "The mixer shows the microphone's level while ClipTool records.",
  as_apps: "Game and chosen apps", as_system: "Everything you hear",
  s_denoise: "Noise filter", h_denoise: "Filters fans, keyboard and hiss out of the microphone",
  dn_off: "Off", dn_normal: "Normal", dn_strong: "Strong",
  h_tracks3: "Game, microphone and apps also on their own, for editing",
  g_stream: "Live stream", s_stream_service: "Service", stream_custom: "Own server",
  s_stream_server: "Server", h_stream_server: "RTMP address of your server",
  s_stream_key: "Stream key", h_stream_key: "From the Twitch dashboard or YouTube Studio – never share it",
  stream_key_show: "Show key", s_stream_quality: "Stream quality", h_stream_quality: "Resolution, frame rate and bitrate. Twitch takes up to about 8 Mbit/s, YouTube up to 50 Mbit/s", h_stream_quality_own: "At most what the game (resolution) and the recording (FPS) have. Graphics card, line and server have to keep up",
  s_hotkey_stream: "Go live", h_hotkey_stream: "Starts and ends the live stream",
});

const fmtClock = (s) => { s = Math.max(0, Math.floor(s || 0)); const h = Math.floor(s / 3600);
  return h ? `${h}:${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}` : fmtTime(s); };

/** Session, live and replay buttons in the sidebar. */
function renderQuick() {
  const i = state.info;
  if (!i) return;
  const sess = $("#session-btn"), live = $("#stream-btn");
  const sOn = i.session_secs != null, lOn = !!i.streaming;
  sess.classList.toggle("on", sOn);
  setText(sess.querySelector(".q-time"), sOn ? fmtClock(i.session_secs) : "");
  setTitle(sess, sOn ? `${t("q_session_on")} · ${fmtInt(i.session_mb || 0)} MB` : t("q_session_tip") + (i.hotkey_session ? ` (${fmtHotkey(i.hotkey_session)})` : ""));
  live.classList.toggle("on", lOn);
  live.classList.toggle("error", lOn && !!i.stream_error);
  setText(live.querySelector(".q-time"), lOn ? (i.stream_secs != null ? fmtClock(i.stream_secs) : "…") : "");
  setTitle(live, lOn ? (i.stream_error || t("q_stream_on")) : t("q_stream_tip") + (i.hotkey_stream ? ` (${fmtHotkey(i.hotkey_stream)})` : ""));
  const replay = $("#replay-btn");
  replay.disabled = i.state !== "running";
  setTitle(replay, t("q_replay_tip") + (i.hotkey_replay ? ` (${fmtHotkey(i.hotkey_replay)})` : ""));
  if (state.view === "settings") { micHint(); hotkeyHints(); }
}
$("#session-btn").onclick = () => invoke("session_toggle").then(() => setTimeout(refreshInfo, 300));
$("#stream-btn").onclick = async () => {
  if (state.info && !state.info.streaming && state.cfg && !state.cfg.stream_key && state.cfg.stream_service !== "custom") {
    // No key yet: straight to the stream settings.
    await leavePlayerTo("settings");
    if (state.view !== "settings") return; // (the effects in the player were not to be dropped)
    state.section = "stream";
    await needSettings();
    const k = $("#stream_key");
    if (k) {
      showSection("stream"); k.scrollIntoView({ block: "center" }); k.focus(); }
  }
  invoke("stream_toggle").then(() => setTimeout(refreshInfo, 300));
};
$("#replay-btn").onclick = () => invoke("replay_now");
T.event.listen("session", refreshInfo);
T.event.listen("stream", refreshInfo);
T.event.listen("stream-error", refreshInfo);

// --- speed (with ramps), sounds, stickers in the player
/** Speed pieces like edits.rs: ramps become 4 steps in and 4 steps out. */
function speedPieces() {
  const out = [];
  for (const e of fx.list) {
    if (e.kind !== "slow") continue;
    if (!e.ramp) { out.push([e.start, e.end, e.speed]); continue; }
    const r = Math.min(0.6, (e.end - e.start) / 4), steps = 4;
    const step = (i) => 1 + ((e.speed - 1) * (i + 1)) / (steps + 1);
    for (let i = 0; i < steps; i++) { const a = e.start + (r * i) / steps; out.push([a, a + r / steps, step(i)]); }
    out.push([e.start + r, e.end - r, e.speed]);
    for (let i = 0; i < steps; i++) { const a = e.end - r + (r * i) / steps; out.push([a, a + r / steps, step(steps - 1 - i)]); }
  }
  return out;
}
/** Playback speed at `now`: the slowest speed covering it, else normal. */
function speedAt(now) {
  let s = null;
  for (const [a, b, v] of speedPieces()) if (now >= a && now < b) s = s == null ? v : Math.min(s, v);
  return s ?? 1;
}

const SOUNDS = ["hit", "airhorn", "boom", "whoosh", "ding"];
const soundName = (s) => (s.startsWith("file:") ? s.slice(5).replace(/\.wav$/i, "") : t("sfx_" + s));
const soundFiles = {};
const audioPool = [];
/** Play a sound effect (several may overlap). */
async function playSound(sound, gain = 1) {
  try {
    if (!soundFiles[sound]) soundFiles[sound] = await invoke("sound_file", { sound });
    let a = audioPool.find((x) => x.paused || x.ended);
    if (!a) { if (audioPool.length >= 6) return; a = new Audio(); audioPool.push(a); }
    a.src = fileUrl(soundFiles[sound]);
    a.volume = Math.min(1, Math.max(0, gain * volume.level));
    a.play().catch(() => {});
  } catch {}
}

$("#fx-sound").onclick = async (ev) => {
  ev.stopPropagation();
  const r = ev.currentTarget.getBoundingClientRect();
  const at = Math.min(Math.max(0, now()), Math.max(0, tl.dur - 0.05));
  let own = [];
  try { own = await invoke("list_sounds"); } catch {}
  popMenu(r.left, r.bottom + 4, [
    ...SOUNDS.map((s) => [s, "&#xE8D6;", t("sfx_" + s)]),
    ...(own.length ? ["-", ...own.slice(0, 8).map((o) => [`file:${o.name}`, "&#xE8D6;", soundName(`file:${o.name}`)])] : []),
    "-", ["own", "&#xE8E5;", t("fx_sound_own")],
  ], (a) => {
    if (a === "own") { fx.soundAt = at; return $("#fx-sound-file").click(); }
    addSound(a, at);
  });
};
function addSound(sound, at) {
  fx.list.push({ kind: "sound", at, sound, volume: 1 });
  drawFx();
  playSound(sound);
}
$("#fx-sound-file").onchange = async (e) => {
  const f = e.target.files[0];
  e.target.value = "";
  if (!f) return;
  const from = place(), sound = await uploadFile("store_sound", f);
  if (sound && place() === from) addSound(sound, fx.soundAt ?? now());
};

$("#fx-reverse").onclick = () => {
  let [a, b] = fxRange();
  if (b - a > 10) { b = a + 10; toast(t("fx_reverse_cut")); } else toast(t("fx_reverse_note"));
  addFx({ kind: "reverse", start: a, end: b });
};

const EMOJIS = ["🔥", "💀", "😂", "😎", "👑", "💯", "🎯", "⚡", "💥", "🏆", "🤯", "😱", "👀", "🗿", "🎉", "❤️", "👍", "😭", "🤡", "🥶",
  "🫡", "😤", "🧠", "🚀", "💎", "🍿", "😈", "🤝", "✨", "🙏"];
/** An emoji drawn as a 256 px PNG (stored once per emoji). */
async function emojiSticker(emoji) {
  const c = document.createElement("canvas");
  c.width = c.height = 256;
  const g = c.getContext("2d");
  g.font = '200px "Segoe UI Emoji", "Segoe UI Symbol", sans-serif';
  g.textAlign = "center";
  g.textBaseline = "middle";
  g.fillText(emoji, 128, 140);
  const blob = await new Promise((res) => c.toBlob(res, "image/png"));
  const code = [...emoji].map((ch) => ch.codePointAt(0).toString(16)).join("-");
  return uploadFile("store_sticker", new File([blob], `emoji-${code}.png`, { type: "image/png" }));
}
async function refreshStickers() {
  try { for (const s of await invoke("list_stickers")) fx.stickers[s.name] = s.path; } catch {}
}
$("#fx-sticker").onclick = async () => {
  const range = fxRange();
  await refreshStickers();
  const own = Object.entries(fx.stickers).filter(([n]) => !n.startsWith("emoji-"));
  const box = document.createElement("div");
  box.className = "fx-form sticker-form";
  box.innerHTML = `<div class="st-head">${esc(t("fx_sticker_emoji"))}</div>
    <div class="emoji-grid">${EMOJIS.map((e) => `<button class="emoji" data-emoji="${e}">${e}</button>`).join("")}</div>
    ${own.length ? `<div class="st-head">${esc(t("fx_sticker_mine"))}</div><div class="emoji-grid mine">${own.map(([n, p]) =>
      `<button class="emoji img" data-name="${esc(n)}" title="${esc(n)}"><img src="${fileUrl(p)}" alt=""></button>`).join("")}</div>` : ""}
    <div class="fx-row"><button class="ghost st-own"><i>&#xE8B9;</i>${esc(t("fx_sticker_own"))}</button>
    <div class="spacer"></div><span>${esc(t("fx_size"))}</span><select class="st-size"><option value="0.15">${esc(t("size_s"))}</option>
    <option value="0.25" selected>${esc(t("size_m"))}</option><option value="0.4">${esc(t("size_l"))}</option></select></div>
    <div class="hint">${esc(t("fx_sticker_hint"))}</div>`;
  let picked = null;
  const shown = modal({ title: t("fx_sticker_title"), body: box, ok: null, cancel: t("cancel") });
  const finish = () => $("#modal-ok").click();
  box.querySelectorAll(".emoji").forEach((b) => (b.onclick = () => { picked = b.dataset.emoji ? { emoji: b.dataset.emoji } : { name: b.dataset.name }; finish(); }));
  box.querySelector(".st-own").onclick = () => $("#fx-sticker-file").click();
  $("#fx-sticker-file").onchange = async (e) => {
    const f = e.target.files[0];
    e.target.value = "";
    if (!f) return;
    picked = { file: f };
    finish();
  };
  await shown;
  $("#fx-sticker-file").onchange = null;
  if (!picked) return;
  const size = +box.querySelector(".st-size").value, from = place();
  const name = await holdPage(async () => {
    const n = picked.emoji ? await emojiSticker(picked.emoji) : picked.file ? await uploadFile("store_sticker", picked.file) : picked.name;
    if (n) await refreshStickers();
    return n;
  });
  if (!name || place() !== from) return;
  addFx({ kind: "sticker", start: range[0], end: range[1], image: name, x: 0.5, y: 0.4, size, ...(picked.emoji ? { emoji: picked.emoji } : {}) });
  if (now() < range[0] || now() >= range[1]) seekTo(range[0]);
};

/** Stickers over the preview; while editing they can be dragged into place. */
function drawStickers(now, rect) {
  const box = $("#fx-stickers");
  const active = fx.list.map((e, i) => [e, i]).filter(([e]) => e.kind === "sticker" && now >= e.start && now < e.end);
  const key = `${fx.on}|${rect.left0}|${rect.top0}|${rect.dw}|${rect.dh}|${active.map(([e, i]) => `${i}:${e.image}:${e.x}:${e.y}:${e.size}`).join(",")}`;
  if (key === fx.stickerKey) return;
  fx.stickerKey = key;
  Object.assign(box.style, { left: `${rect.left0}px`, top: `${rect.top0}px`, width: `${rect.dw}px`, height: `${rect.dh}px` });
  box.replaceChildren(...active.map(([e, i]) => {
    const img = document.createElement("img");
    img.className = "fx-st" + (fx.on ? " movable" : "");
    img.draggable = false;
    if (fx.stickers[e.image]) img.src = fileUrl(fx.stickers[e.image]);
    img.style.height = `${rect.dh * e.size}px`;
    img.style.left = `${e.x * rect.dw}px`;
    img.style.top = `${e.y * rect.dh}px`;
    img.onpointerdown = (ev) => {
      if (!fx.on) return;
      ev.stopPropagation();
      ev.preventDefault();
      img.setPointerCapture(ev.pointerId);
      video.pause();
      fx.drag = { i, x: ev.clientX, y: ev.clientY, sx: e.x, sy: e.y };
    };
    img.onpointermove = (ev) => {
      if (!fx.drag || fx.drag.i !== i) return;
      const clamp01 = (v) => Math.min(1, Math.max(0, v));
      e.x = clamp01(fx.drag.sx + (ev.clientX - fx.drag.x) / rect.dw);
      e.y = clamp01(fx.drag.sy + (ev.clientY - fx.drag.y) / rect.dh);
      img.style.left = `${e.x * rect.dw}px`;
      img.style.top = `${e.y * rect.dh}px`;
    };
    img.onpointerup = img.onpointercancel = () => { fx.drag = null; fx.stickerKey = ""; wake(); };
    img.onclick = (ev) => ev.stopPropagation();
    return img;
  }));
}

// --- share link
$("#share-btn").onclick = () => state.current && shareLink(state.current);
async function shareLink(path) {
  if (!(await shareConsent())) return;
  stopHover();
  const [start, end] = exportRange(path);
  const job = working(t("share_preparing"));
  const stop = await T.event.listen("share-progress", (e) =>
    job.set(e.payload < 0 ? t("share_preparing") : t("share_uploading", { p: e.payload })));
  const res = await run("share_link", { path, start, end }, job).catch(() => null);
  stop();
  job.end();
  if (!res) return;
  // The link alone, or with whether it could be copied.
  const { link, copied = true } = typeof res === "string" ? { link: res } : res;
  const box = document.createElement("div");
  box.innerHTML = `<p>${esc(t(copied ? "share_done_body" : "share_nocopy_body"))}</p><p class="share-url"></p><div class="share-actions">
    <button class="ghost sh-copy"><i>&#xE8C8;</i>${esc(t(copied ? "share_copy" : "share_copy_first"))}</button>
    <button class="ghost sh-open"><i>&#xE774;</i>${esc(t("share_open"))}</button></div>`;
  box.querySelector(".share-url").textContent = link;
  box.querySelector(".sh-copy").onclick = () => navigator.clipboard.writeText(link)
    .then(() => toast(t("share_copied")), () => toast(t("share_nocopy"), { error: true }));
  box.querySelector(".sh-open").onclick = () => invoke("clip_action", { action: "url", path: link }).catch(() => {});
  await modal({ title: t(copied ? "share_done_title" : "share_nocopy_title"), body: box, ok: t("done"), cancel: null });
}

// ------------------------------------------------------------------- 2.9
Object.assign(STR.de, {
  h_auto_valo2: "Liest den Killfeed am Bildschirm – Streamer-Modus im Spiel ausschalten. Clutch: allein gegen mehrere gewonnen",
  s_twitch_channel: "Twitch-Kanal", h_twitch_channel: "Für Chat und Hinweise im Stream (nur lesen, kein Login)", twitch_channel_ph: "dein Kanalname",
  s_overlay_chat: "Chat im Stream", h_overlay_chat: "Die letzten Nachrichten aus deinem Twitch-Chat",
  s_overlay_alerts: "Hinweise im Stream", h_overlay_alerts: "Neue Abos, verschenkte Abos, Raids und Bits",
  s_overlay_text: "Eigener Text im Stream", h_overlay_text: "Steht unten rechts, z. B. dein Discord", overlay_text_ph: "z. B. discord.gg/…",
  g_remote: "ClipTool aufs Handy", s_remote: "Handy-App", h_remote: "Clips am iPhone oder Android-Handy ansehen, kürzen, teilen und laden, dazu ClipTool fernsteuern – im WLAN oder unterwegs",
  s_remote_qr: "Mit dem Handy verbinden", h_remote_qr: "Code scannen; iPhone: in Safari Teilen → „Zum Home-Bildschirm“", remote_show: "QR-Code zeigen",
  remote_title: "ClipTool aufs Handy", remote_scan: "Richte die Kamera deines Handys auf den Code und öffne den Link. Handy und PC müssen im selben WLAN sein, und ClipTool muss am PC laufen.",
  remote_home: "iPhone: In Safari auf Teilen und „Zum Home-Bildschirm“ tippen – dann ist ClipTool eine App mit eigenem Symbol.",
  remote_new: "Neuen Link erstellen", remote_new_hint: "Der alte Link funktioniert dann nicht mehr.", remote_firewall: "Fragt Windows nach der Firewall, auf „Zulassen“ klicken.",
  s_away: "Unterwegs", h_away: "Handy-App überall, nicht nur im WLAN – solange der PC an ist. Läuft über den ClipTool-Server: Er speichert nichts und jeder PC hat seine eigene geheime Adresse. Der Betreiber könnte beim Durchleiten mitlesen",
  s_away_control: "Unterwegs fernsteuern", h_away_control: "Unterwegs auch löschen, umbenennen, aufnehmen, streamen und Screenshots machen. Aus ist sicherer: Wer den Server betreibt oder knackt, könnte es sonst auch. Im WLAN geht es immer",
  s_relay: "Eigener Server", h_relay: "Nur wenn du selbst einen Weiterleitungs-Server hast: Verbindungscode einfügen. Er wird statt des ClipTool-Servers benutzt",
  away_tip: "Auch unterwegs? Schalte in den Einstellungen „Unterwegs“ ein.",
  remote_scan_away: "Richte die Kamera deines Handys auf den Code und öffne den Link. Er geht überall – im WLAN und unterwegs –, solange ClipTool am PC läuft.",
  away_lan: "Nur im WLAN:", away_connecting: "Unterwegs: verbinde mit dem Server …", away_error: "Unterwegs: keine Verbindung – {e}",
  s_perf_data: "Leistungsdaten mitschreiben", h_perf_data: "FPS, Frametimes, CPU und GPU zu jedem Clip – als Kurve im Player",
  s_recap: "Rückblick nach jedem Spiel", h_recap: "Die besten Momente der Session als 60-Sekunden-Video im Hochformat (TikTok, Shorts)",
  s_recap_now: "Rückblick erstellen", h_recap_now: "Aus der letzten Spiel-Session",
  s_beats: "Im Takt der Musik schneiden", h_beats: "Übergänge auf den Beats, kurze Zooms auf den starken Schlägen",
  s_archive: "Speicher sparen", h_archive: "Clips nach dieser Zeit in AV1 umwandeln – gleiches Bild, meist 60–80 % kleiner. Nur wenn kein Spiel läuft",
  s_archive_favs: "Favoriten auch umwandeln", s_archive_now: "Jetzt umwandeln", h_archive_now: "Clips, die älter sind als eingestellt (sonst 30 Tage)",
  archive_now: "Umwandeln", archive_busy: "Wandle um … {done} von {total}", archive_done: "{n} Clips umgewandelt, {size} gespart", archive_nothing: "Nichts zu tun",
  perf_btn: "Leistung", perf_tip: "FPS, CPU und GPU während der Aufnahme", perf_none: "Für diesen Clip gibt es keine Leistungsdaten (vor 2.9 oder ausgeschaltet).",
  perf_fps: "Ø {v} FPS", perf_low: "1 % Low {v}", perf_cpu: "CPU {v} %", perf_gpu: "GPU {v} %", perf_temp: "{v} °C", perf_ft: "max. {v} ms",
});
Object.assign(STR.en, {
  h_auto_valo2: "Reads the kill feed on screen – turn off streamer mode in the game. Clutch: won alone against several",
  s_twitch_channel: "Twitch channel", h_twitch_channel: "For chat and alerts in the stream (read only, no login)", twitch_channel_ph: "your channel name",
  s_overlay_chat: "Chat in the stream", h_overlay_chat: "The latest messages from your Twitch chat",
  s_overlay_alerts: "Alerts in the stream", h_overlay_alerts: "New subs, gifted subs, raids and bits",
  s_overlay_text: "Own text in the stream", h_overlay_text: "Bottom right, e.g. your Discord", overlay_text_ph: "e.g. discord.gg/…",
  g_remote: "ClipTool on your phone", s_remote: "Phone app", h_remote: "Watch, trim, share and download clips on your iPhone or Android phone and control ClipTool – on Wi-Fi or on the go",
  s_remote_qr: "Connect your phone", h_remote_qr: "Scan the code; iPhone: Share → “Add to Home Screen” in Safari", remote_show: "Show QR code",
  remote_title: "ClipTool on your phone", remote_scan: "Point your phone's camera at the code and open the link. Phone and PC must be on the same Wi-Fi, and ClipTool must run on the PC.",
  remote_home: "iPhone: tap Share and “Add to Home Screen” in Safari – then ClipTool is an app with its own icon.",
  remote_new: "Create a new link", remote_new_hint: "The old link stops working.", remote_firewall: "If Windows asks about the firewall, click “Allow”.",
  s_away: "On the go", h_away: "The phone app anywhere, not just on Wi-Fi – while the PC is on. Runs through ClipTool's server: it stores nothing, and every PC has its own secret address. Its operator could read along as data passes through",
  s_away_control: "Remote control on the go", h_away_control: "On the go also delete, rename, record, stream and take screenshots. Off is safer: whoever runs the server, or breaks into it, could do it too. On Wi-Fi it always works",
  s_relay: "Own server", h_relay: "Only if you run a relay server yourself: paste its connection code. It is used instead of ClipTool's server",
  away_tip: "On the go too? Turn on “On the go” in the settings.",
  remote_scan_away: "Point your phone's camera at the code and open the link. It works anywhere – on Wi-Fi and on the go – while ClipTool runs on the PC.",
  away_lan: "Wi-Fi only:", away_connecting: "On the go: connecting to the server …", away_error: "On the go: no connection – {e}",
  s_perf_data: "Record performance data", h_perf_data: "FPS, frame times, CPU and GPU with every clip – as a graph in the player",
  s_recap: "Recap after every game", h_recap: "The best moments of the session as a 60-second vertical video (TikTok, Shorts)",
  s_recap_now: "Create a recap", h_recap_now: "From the last game session",
  s_beats: "Cut on the beat", h_beats: "Transitions on the beats, short zooms on the strong ones",
  s_archive: "Save space", h_archive: "Convert clips to AV1 after this time – same picture, usually 60–80 % smaller. Only while no game runs",
  s_archive_favs: "Convert favorites too", s_archive_now: "Convert now", h_archive_now: "Clips older than set (else 30 days)",
  archive_now: "Convert", archive_busy: "Converting … {done} of {total}", archive_done: "{n} clips converted, {size} saved", archive_nothing: "Nothing to do",
  perf_btn: "Performance", perf_tip: "FPS, CPU and GPU while recording", perf_none: "No performance data for this clip (before 2.9 or turned off).",
  perf_fps: "Avg {v} FPS", perf_low: "1 % low {v}", perf_cpu: "CPU {v} %", perf_gpu: "GPU {v} %", perf_temp: "{v} °C", perf_ft: "max {v} ms",
});

T.event.listen("archive-progress", (e) => {
  // `converted`: the clips really made smaller, not the ones skipped or failed (`done` counts them all).
  const [done, total, saved, converted = done] = e.payload;
  const out = $("#archive-result");
  if (!out || !total) return;
  out.textContent = done < total ? t("archive_busy", { done, total })
    : converted ? t("archive_done", { n: converted, size: fmtSize(saved) }) : t("archive_nothing");
});
T.event.listen("clips-changed", () => !document.hidden && (state.view === "clips" || state.view === "player") && loadClips());

/** QR code of the phone remote, and a new link if wanted. */
async function showRemote() {
  let info;
  try { info = await run("remote_info"); } catch { return; }
  if (!info) return;
  const box = document.createElement("div");
  box.className = "phone";
  let cur = info;
  const fill = (i) => {
    cur = i;
    // While the relay server is connected, its link: it works at home and on the go.
    const away = i.away_url, st = i.away ? i.away.state : "off";
    const line = away ? "" : st === "connecting" ? t("away_connecting") : st === "error" ? t("away_error", { e: i.away.error || "" }) : "";
    box.innerHTML = `<div class="qr">${away ? i.away_qr : i.qr}</div><div class="phone-text">
      <p>${esc(t(away ? "remote_scan_away" : "remote_scan"))}</p><p class="url">${esc(away || i.url)}</p>
      ${away ? `<p class="muted">${esc(t("away_lan"))} ${esc(i.url)}</p>` : ""}${line ? `<p class="muted away-state">${esc(line)}</p>` : ""}
      ${!away && st === "off" ? `<p class="muted">${esc(t("away_tip"))}</p>` : ""}
      <p class="muted">${esc(t("remote_home"))}</p>${away ? "" : `<p class="muted">${esc(t("remote_firewall"))}</p>`}
      <p><button class="ghost remote-new">${esc(t("remote_new"))}</button></p><p class="muted">${esc(t("remote_new_hint"))}</p></div>`;
    box.querySelector(".remote-new").onclick = async () => {
      try { const n = await invoke("remote_new_link"); if (n) fill(n); } catch (e) { toast(String(e), { error: true }); }
    };
  };
  fill(info);
  // The connection to the relay server can come up (or drop) while the code is shown.
  const timer = setInterval(async () => {
    if (document.hidden) return;
    try {
      const n = await invoke("remote_info");
      const key = (i) => JSON.stringify([i.away_url, i.away]);
      if (n && key(n) !== key(cur)) fill(n);
    } catch { /* shown again on the next try */ }
  }, 2000);
  await modal({ title: t("remote_title"), body: box, ok: t("done"), cancel: null, passive: true });
  clearInterval(timer);
}

// --- performance graph in the player
const perf = { path: null, data: null, open: false, w: 0 };
async function loadPerf(path) {
  perf.path = path;
  perf.data = null;
  drawPerf();
  try {
    const d = await invoke("perf_data", { path });
    if (state.current === path) { perf.data = d; drawPerf(); }
  } catch {}
}
function drawPerf() {
  const btn = $("#perf-btn"), panel = $("#perf-panel");
  const d = perf.data;
  btn.disabled = !d;
  btn.classList.toggle("hidden", !d); // clips without the data (before 2.9, or turned off) have no graph to show
  btn.title = d ? t("perf_tip") : t("perf_none");
  btn.classList.toggle("on", perf.open && !!d);
  panel.classList.toggle("hidden", !(perf.open && d && state.view === "player"));
  if (!d || !perf.open) return;
  const r = (v) => Math.round(v);
  const chips = [
    d.avg_fps != null && t("perf_fps", { v: r(d.avg_fps) }),
    d.low_fps != null && t("perf_low", { v: r(d.low_fps) }),
    d.worst_ft != null && t("perf_ft", { v: r(d.worst_ft) }),
    d.avg_cpu != null && t("perf_cpu", { v: r(d.avg_cpu) }),
    d.avg_gpu != null && t("perf_gpu", { v: r(d.avg_gpu) }),
    d.max_temp != null && t("perf_temp", { v: r(d.max_temp) }),
  ].filter(Boolean);
  $("#perf-chips").innerHTML = chips.map((c, i) => `<span class="pchip p${i < 2 ? "fps" : i === 3 ? "cpu" : i === 4 ? "gpu" : ""}">${esc(c)}</span>`).join("");
  const cv = $("#perf-chart");
  const dpr = devicePixelRatio || 1;
  const W = cv.clientWidth, H = cv.clientHeight;
  perf.w = W;
  cv.width = W * dpr;
  cv.height = H * dpr;
  const g = cv.getContext("2d");
  g.scale(dpr, dpr);
  g.clearRect(0, 0, W, H);
  const dur = tl.dur || (d.points.length ? d.points[d.points.length - 1].t : 1);
  const css = getComputedStyle(document.documentElement);
  const x = (tt) => (W * Math.min(tt, dur)) / dur;
  const maxFps = Math.max(60, ...d.points.map((p) => p.fps || 0)) * 1.1;
  // Grid: 0 and the top.
  g.strokeStyle = css.getPropertyValue("--line-strong");
  g.lineWidth = 1;
  g.beginPath(); g.moveTo(0, H - 0.5); g.lineTo(W, H - 0.5); g.stroke();
  const line = (key, max, color, width) => {
    g.strokeStyle = color;
    g.lineWidth = width;
    g.lineJoin = "round";
    g.beginPath();
    let on = false;
    for (const p of d.points) {
      const v = p[key];
      if (v == null) { on = false; continue; }
      const px = x(p.t), py = H - 3 - ((H - 6) * Math.min(v, max)) / max;
      if (on) g.lineTo(px, py); else g.moveTo(px, py);
      on = true;
    }
    g.stroke();
  };
  line("cpu", 100, "#6d7cf6", 1.5);
  line("gpu", 100, "#2fbf87", 1.5);
  line("fps", maxFps, css.getPropertyValue("--accent").trim() || "#ff5266", 2);
  drawPos();
}
$("#perf-btn").onclick = () => { perf.open = !perf.open; drawPerf(); };
addEventListener("resize", () => perf.open && drawPerf());

// ------------------------------------------------------------------- 2.16
Object.assign(STR.de, {
  settings_failed: "Die Einstellungen ließen sich nicht laden.",
  hotkey_taken: "Schon von einem anderen Programm belegt – bitte eine andere Taste wählen",
  hotkey_reserved: "F12 ohne Zusatztaste hält Windows frei – bitte Strg, Alt oder Umschalt dazunehmen",
  discord_nocopy: "Gespeichert: {f}. Kopieren ging nicht, die Zwischenablage ist gerade belegt.",
  share_nocopy_title: "Link erstellt", share_nocopy_body: "Kopieren ging nicht, die Zwischenablage ist gerade belegt. Hier ist der Link:",
  share_copy_first: "Link kopieren", share_nocopy: "Kopieren ging nicht.",
  after_game: "Direkt nach dem Spiel", h_archive_game: "Clips werden in AV1 umgewandelt, sobald kein Spiel mehr läuft – gleiches Bild, meist 60–80 % kleiner",
  s_cost: "Platzbedarf", cost: "Höchstens ≈ {mb} MB pro Clip ({s} s) · Puffer höchstens ≈ {gb} GB", cost_ram: "im Arbeitsspeicher", cost_disk: "auf der Festplatte",
  save_space: "Platzsparend einstellen", save_space_done: "Eingetragen – mit „Übernehmen“ speichern",
  file_gone: "Der Clip ist nicht mehr da – gelöscht, umbenannt oder verschoben.",
  apply_first: "Erst mit „Übernehmen“ speichern – bis dahin gelten die alten Einstellungen",
  cleanup_ask: "Clips, die nach diesen Einstellungen zu alt sind oder über die Ordnergröße gehen, jetzt in den Papierkorb verschieben? Favoriten bleiben.",
  archive_running: "Läuft schon im Hintergrund …",
});
Object.assign(STR.en, {
  settings_failed: "The settings could not be loaded.",
  hotkey_taken: "Already used by another program – please pick another key",
  hotkey_reserved: "Windows keeps F12 without a modifier key – please add Ctrl, Alt or Shift",
  discord_nocopy: "Saved: {f}. It could not be copied, the clipboard is in use right now.",
  share_nocopy_title: "Link created", share_nocopy_body: "It could not be copied, the clipboard is in use right now. Here is the link:",
  share_copy_first: "Copy link", share_nocopy: "It could not be copied.",
  after_game: "Right after the game", h_archive_game: "Clips are converted to AV1 as soon as no game runs – same picture, usually 60–80 % smaller",
  s_cost: "Space needed", cost: "At most ≈ {mb} MB per clip ({s} s) · buffer at most ≈ {gb} GB", cost_ram: "in memory", cost_disk: "on the drive",
  save_space: "Set to save space", save_space_done: "Filled in – save it with “Apply”",
  file_gone: "The clip is gone – deleted, renamed or moved.",
  apply_first: "Save with “Apply” first – until then the old settings count",
  cleanup_ask: "Move the clips that are too old by these settings, or above the folder size, to the recycle bin now? Favorites stay.",
  archive_running: "Already running in the background …",
});

// --- where the user was, for the page of the next opening
/** Written whenever the page is not seen any more (from then on it may be thrown away). */
function savePage() {
  if (!state.loaded) return; // nothing to see yet: what the page before has written stays
  const { path, pos, a, b } = state.view === "player" ? videoAt() : {};
  const page = { at: Date.now(), view: state.view, section: state.section, sort: state.sort, favOnly: state.favOnly, game: $("#game-filter").value,
    search: $("#search").value, scroll: grid.back || (state.view === "clips" ? gridAnchor() : grid.at), selected: state.selected,
    checked: [...state.checked].slice(0, 2000), clip: path ? { path, pos, a, b } : null, perf: perf.open };
  try { localStorage.setItem("page", JSON.stringify(page)); } catch {}
}
/** Before the list is there: what decides how it looks. `fresh`: ClipTool itself has just started, only the order counts. */
function restoreList(fresh) {
  let page = null;
  try { page = JSON.parse(localStorage.getItem("page")); } catch {}
  if (!page) return null;
  if (["new", "old", "size", "length", "game"].includes(page.sort)) state.sort = page.sort;
  if (fresh || !(Date.now() - page.at < 12 * 3600e3)) return null;
  Object.assign(state, { favOnly: !!page.favOnly, wantGame: page.game, selected: page.selected || null });
  if (SECTIONS.some(([id]) => id === page.section)) state.section = page.section;
  $("#search").value = page.search || "";
  grid.back = page.scroll || null;
  grid.later = page.view !== "clips";
  perf.open = !!page.perf;
  return page;
}
/** Afterwards: the page itself. (Nothing plays by itself.) */
function restoreView(page) {
  if (page && Array.isArray(page.checked) && page.checked.length && !state.checked.size) {
    const there = new Set(state.clips.map((c) => c.path));
    page.checked.forEach((p) => there.has(p) && state.checked.add(p));
    markTiles();
    renderSelectBar();
  }
  if (!page || state.view !== "clips") return;
  if (page.view === "stats" || page.view === "settings") go(page.view);
  else if (page.view === "player" && page.clip && state.clips.some((c) => c.path === page.clip.path)) {
    openClip(page.clip.path, null, { ...page.clip, play: false });
    state.selected = page.selected || page.clip.path;
  } else showGridBack();
}

// ------------------------------------------------------------------- 2.19.5
Object.assign(STR.de, {
  select_mode: "Mehrere auswählen", select_all: "Alle auswählen", select_none: "Keine auswählen", sel_send: "Senden",
  copied_many: "{n} Dateien kopiert – in Discord oder im Explorer mit Strg+V einfügen", copy_failed: "Kopieren ging nicht: {e}",
  discord_ready_many: "{n} Clips kopiert – in Discord mit Strg+V einfügen",
  discord_ready_ten: "{n} Clips kopiert – in Discord mit Strg+V einfügen. Discord nimmt höchstens 10 Dateien pro Nachricht.",
  sent_many: "{n} Clips an Discord gesendet", some_failed: "{n} von {all} gingen nicht",
  share_first_title_many: "{n} Clips öffentlich hochladen?",
  share_first_body_many: "Die Clips werden zu {host} hochgeladen. Jeder mit einem Link kann den Clip ansehen. Es wird kein Konto gebraucht.",
  share_many_title: "Links kopiert", share_many_body: "Die {n} Links sind in der Zwischenablage – einfach mit Strg+V einfügen.",
  share_copied_many: "Links kopiert",
  copied_one: "1 Datei kopiert – in Discord oder im Explorer mit Strg+V einfügen",
  discord_ready_one: "Clip kopiert – in Discord mit Strg+V einfügen", sent_one: "1 Clip an Discord gesendet",
  some_failed_one: "1 von {all} ging nicht",
  share_nocopy_title_many: "Links erstellt", share_copy_first_many: "Links kopieren",
  share_nocopy_body_many: "Kopieren ging nicht, die Zwischenablage ist gerade belegt. Hier sind die Links:",
  cannot_play: "Dieser Clip lässt sich hier nicht abspielen. Für HEVC- und AV1-Clips braucht Windows die passende Erweiterung aus dem Microsoft Store (HEVC-Videoerweiterungen, AV1 Video Extension).",
  open_external: "Mit anderem Player öffnen",
});
Object.assign(STR.en, {
  select_mode: "Select several", select_all: "Select all", select_none: "Select none", sel_send: "Send",
  copied_many: "{n} files copied – paste into Discord or Explorer with Ctrl+V", copy_failed: "Could not copy: {e}",
  discord_ready_many: "{n} clips copied – paste into Discord with Ctrl+V",
  discord_ready_ten: "{n} clips copied – paste into Discord with Ctrl+V. Discord takes at most 10 files per message.",
  sent_many: "{n} clips sent to Discord", some_failed: "{n} of {all} did not work",
  share_first_title_many: "Upload {n} clips publicly?",
  share_first_body_many: "The clips are uploaded to {host}. Anyone with a link can watch that clip. No account is needed.",
  share_many_title: "Links copied", share_many_body: "The {n} links are on the clipboard – just paste them with Ctrl+V.",
  share_copied_many: "Links copied",
  copied_one: "1 file copied – paste into Discord or Explorer with Ctrl+V",
  discord_ready_one: "Clip copied – paste into Discord with Ctrl+V", sent_one: "1 clip sent to Discord",
  some_failed_one: "1 of {all} did not work",
  share_nocopy_title_many: "Links created", share_copy_first_many: "Copy links",
  share_nocopy_body_many: "They could not be copied, the clipboard is in use right now. Here are the links:",
  cannot_play: "This clip cannot be played here. For HEVC and AV1 clips Windows needs the matching extension from the Microsoft Store (HEVC Video Extensions, AV1 Video Extension).",
  open_external: "Open in another player",
});

// ------------------------------------------------------------------- init
try {
  const v = parseFloat(localStorage.getItem("volume"));
  setVolume(Number.isFinite(v) ? v : 0.8, false);
} catch { setVolume(0.8, false); }
(async () => {
  // The clips do not wait for the settings (those list the sound devices, which takes a moment).
  const settings = invoke("get_config").then((c) => { state.cfg ??= c; }).catch(() => {}); // (the settings page asks again)
  await refreshInfo();
  applyStaticTexts();
  markFocus();
  // "Later" holds for this run of ClipTool, through all its pages.
  if (state.info.fresh === false) try { state.promptedFor = localStorage.getItem("update-later"); } catch {}
  const page = restoreList(state.info.fresh !== false);
  const first = Promise.all([settings, loadClips()]).then(() => restoreView(page)).catch(() => {}).finally(() => (state.ready = true));
  await Promise.race([first, new Promise((r) => setTimeout(r, 800))]); // the window does not wait for a very slow drive
  renderStatus();
  invoke("ui_ready").catch(() => {});
  await settings;
  renderStatus();
})();
