//! Texts shown by the Rust side (tray, notifications, errors) in German and English.
//! The web interface has its own table in ui/app.js.

use std::sync::atomic::{AtomicU8, Ordering};

static LANG: AtomicU8 = AtomicU8::new(0); // 0 = de, 1 = en

/// Apply the "language" setting: "de", "en" or "auto" (Windows display language).
pub fn set(setting: &str) {
    let en = match setting {
        "de" => false,
        "en" => true,
        _ => !system_is_german(),
    };
    LANG.store(en as u8, Ordering::Relaxed);
}

fn system_is_german() -> bool {
    // Primary language id 0x07 = German (de-DE, de-AT, de-CH, ...).
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() & 0x3ff == 0x07 }
}

/// "de" or "en".
pub fn current() -> &'static str {
    if LANG.load(Ordering::Relaxed) == 1 { "en" } else { "de" }
}

/// Text for `key` in the current language (the key itself if unknown).
pub fn t(key: &'static str) -> &'static str {
    let en = LANG.load(Ordering::Relaxed) == 1;
    TEXTS.iter().find(|(k, _, _)| *k == key).map(|(_, de, e)| if en { *e } else { *de }).unwrap_or(key)
}

/// `t` with `{name}` placeholders filled in.
pub fn tf(key: &'static str, vars: &[(&str, &str)]) -> String {
    let mut s = t(key).to_string();
    for (k, v) in vars {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

const TEXTS: &[(&str, &str, &str)] = &[
    ("status_off", "Aufnahme ist aus", "Recording is off"),
    ("status_starting", "Starte Aufnahme …", "Starting recording …"),
    ("status_restarting", "Starte Aufnahme neu …", "Restarting recording …"),
    ("tray_open", "Öffnen", "Open"),
    ("tray_save", "Clip speichern", "Save clip"),
    ("tray_start", "Aufnahme starten", "Start recording"),
    ("tray_stop", "Aufnahme stoppen", "Stop recording"),
    ("tray_folder", "Clip-Ordner öffnen", "Open clip folder"),
    ("tray_quit", "Beenden", "Quit"),
    ("tip_running", "Aufnahme läuft", "Recording"),
    ("tip_starting", "Startet …", "Starting …"),
    ("tip_error", "Fehler", "Error"),
    ("tip_off", "Aufnahme aus", "Recording off"),
    ("tip_quitting", "ClipTool wird beendet …", "ClipTool is ending …"),
    ("folder_unusable", "In diesen Ordner kann nicht gespeichert werden. Wähl einen anderen Speicherort.",
     "Nothing can be saved to this folder. Choose another one."),
    ("folder_fallback", "Der Clip-Ordner ist nicht erreichbar. Gespeichert in: {d}", "The clip folder cannot be reached. Saved to: {d}"),
    ("update_not_started", "Der Installer wurde nicht ausgeführt (Code {e}). ClipTool läuft in der alten Version weiter.",
     "The installer did not run (code {e}). ClipTool goes on in the old version."),
    ("err_title", "ClipTool – Fehler", "ClipTool – Error"),
    ("hotkey_taken_title", "Hotkey belegt", "Hotkey in use"),
    ("hotkey_taken", "Hotkey „{hk}“ ist schon von einem anderen Programm belegt.",
     "Hotkey “{hk}” is already used by another program."),
    ("hotkey_reserved", "Hotkey „{hk}“: F12 ohne Zusatztaste hält Windows für sich frei (mit Strg, Alt oder Umschalt geht es).",
     "Hotkey “{hk}”: Windows keeps F12 without a modifier key for itself (with Ctrl, Alt or Shift it works)."),
    ("hotkey_choose", "Bitte in den Einstellungen einen anderen wählen.", "Please pick another one in the settings."),
    ("hotkey_empty", "leerer Hotkey", "empty hotkey"),
    ("hotkey_bad_mod", "unbekannte Modifier-Taste: {k}", "unknown modifier key: {k}"),
    ("hotkey_bad_key", "unbekannte Taste: {k}", "unknown key: {k}"),
    ("no_clip_title", "Kein Clip gespeichert", "No clip saved"),
    ("no_clip", "Aufnahme ist aus – erst „Aufnahme starten“ klicken, dann speichert der Hotkey Clips.",
     "Recording is off – click “Start recording” first, then the hotkey saves clips."),
    ("saved_title", "Clip gespeichert", "Clip saved"),
    ("saved", "Clip gespeichert: {name}", "Clip saved: {name}"),
    ("save_failed_title", "Clip fehlgeschlagen", "Clip failed"),
    ("copied", "Clip kopiert – in Discord oder im Explorer mit Strg+V einfügen",
     "Clip copied – paste it into Discord or Explorer with Ctrl+V"),
    ("delete_failed", "Datei konnte nicht gelöscht werden (noch geöffnet?).", "Could not delete the file (still open?)."),
    ("invalid_name", "Ungültiger Name", "Invalid name"),
    ("name_exists", "Es gibt schon eine Datei mit diesem Namen.", "A file with this name already exists."),
    ("file_missing", "Datei fehlt", "File is missing"),
    ("tray_hint_title", "ClipTool läuft weiter", "ClipTool keeps running"),
    ("tray_hint", "Clips weiter mit {hk}. Beenden über das Tray-Icon.", "Keep saving clips with {hk}. Quit from the tray icon."),
    ("ffmpeg_missing", "ffmpeg.exe nicht gefunden. Installieren: winget install Gyan.FFmpeg",
     "ffmpeg.exe not found. Install it: winget install Gyan.FFmpeg"),
    ("no_encoder", "Kein funktionierender Video-Encoder gefunden.", "No working video encoder found."),
    ("no_window", "ClipTool kann sein Fenster nicht öffnen ({e}).\n\nMeist fehlt die Microsoft Edge WebView2 Runtime oder sie ist beschädigt. Lade sie bei Microsoft herunter (Suche: „WebView2 Runtime“), installiere sie und starte ClipTool neu.\n\nDie Aufnahme und die Hotkeys laufen trotzdem, über das Symbol im Infobereich.",
     "ClipTool cannot open its window ({e}).\n\nMost often the Microsoft Edge WebView2 Runtime is missing or broken. Download it from Microsoft (search: \"WebView2 Runtime\"), install it and start ClipTool again.\n\nRecording and the hotkeys work all the same, from the icon in the notification area."),
    ("encoder_fallback_title", "Anderer Encoder", "Another encoder"),
    ("encoder_fallback", "Der gewählte Encoder {wanted} ging gerade nicht. ClipTool nimmt deshalb mit {used} auf und versucht {wanted} beim nächsten Spiel wieder. Bleibt es so, hilft oft ein aktueller Grafiktreiber; sonst stell in den Einstellungen den Encoder auf Automatisch.",
     "The chosen encoder {wanted} did not work just now, so ClipTool records with {used} and tries {wanted} again with the next game. If it stays like this, an up-to-date graphics driver often helps; otherwise set the encoder to Automatic in the settings."),
    ("cpu_encoder_title", "Aufnahme mit dem Prozessor", "Recording with the processor"),
    ("cpu_encoder", "Kein Video-Encoder der Grafikkarte funktioniert. ClipTool nimmt deshalb mit dem Prozessor auf, mit höchstens {fps} statt {want} FPS. Oft hilft ein aktueller Grafiktreiber.",
     "No video encoder of the graphics card works, so ClipTool records with the processor, at {fps} FPS at most instead of {want}. An up-to-date graphics driver often helps."),
    ("cpu_encoder_same", "Kein Video-Encoder der Grafikkarte funktioniert. ClipTool nimmt deshalb mit dem Prozessor auf. Oft hilft ein aktueller Grafiktreiber.",
     "No video encoder of the graphics card works, so ClipTool records with the processor. An up-to-date graphics driver often helps."),
    ("cpu_encoder_driver_same", "Dein NVIDIA-Treiber ist zu alt für die Aufnahme mit der Grafikkarte. ClipTool nimmt deshalb mit dem Prozessor auf. Aktualisiere den Treiber (Version {driver} oder neuer) in der NVIDIA App oder auf nvidia.com und starte ClipTool neu. Für sehr alte Karten (GTX 600, die meisten GTX 700, GT 710/730) gibt es keinen so neuen Treiber; dort bleibt es beim Prozessor.",
     "Your NVIDIA driver is too old for recording with the graphics card, so ClipTool records with the processor. Update the driver (version {driver} or newer) in the NVIDIA app or on nvidia.com and start ClipTool again. Very old cards (GTX 600, most GTX 700, GT 710/730) get no driver that new; there it stays with the processor."),
    ("cpu_encoder_driver", "Dein NVIDIA-Treiber ist zu alt für die Aufnahme mit der Grafikkarte. ClipTool nimmt deshalb mit dem Prozessor auf, mit höchstens {fps} statt {want} FPS. Aktualisiere den Treiber (Version {driver} oder neuer) in der NVIDIA App oder auf nvidia.com und starte ClipTool neu. Für sehr alte Karten (GTX 600, die meisten GTX 700, GT 710/730) gibt es keinen so neuen Treiber; dort bleibt es beim Prozessor.",
     "Your NVIDIA driver is too old for recording with the graphics card, so ClipTool records with the processor, at {fps} FPS at most instead of {want}. Update the driver (version {driver} or newer) in the NVIDIA app or on nvidia.com and start ClipTool again. Very old cards (GTX 600, most GTX 700, GT 710/730) get no driver that new; there it stays with the processor."),
    ("ffmpeg_start", "ffmpeg konnte nicht starten: {e}", "ffmpeg could not start: {e}"),
    ("ffmpeg_died", "ffmpeg ist sofort beendet: {e}", "ffmpeg stopped right away: {e}"),
    ("rec_aborted", "Aufnahme abgebrochen: {e}", "Recording stopped: {e}"),
    ("unknown_error", "unbekannter Fehler", "unknown error"),
    ("buffer_empty", "Buffer ist leer. Läuft die Aufnahme?", "The buffer is empty. Is recording on?"),
    ("save_failed", "Clip speichern fehlgeschlagen: {e}", "Saving the clip failed: {e}"),
    ("monitor_missing", "Monitor {n} nicht gefunden.", "Monitor {n} not found."),
    ("ffmpeg_error", "ffmpeg Fehler", "ffmpeg error"),
    ("trim_suffix", "schnitt", "trim"),
    ("screenshot_failed", "Screenshot fehlgeschlagen.", "Screenshot failed."),
    ("overlay_saved", "Clip gespeichert · {s} s", "Clip saved · {s} s"),
    ("overlay_auto", "Auto-Clip · {l}", "Auto clip · {l}"),
    ("overlay_shot", "Screenshot gespeichert", "Screenshot saved"),
    ("webhook_invalid", "Das ist keine Discord-Webhook-Adresse.", "This is not a Discord webhook URL."),
    ("webhook_missing", "Erst in den Einstellungen einen Discord-Webhook eintragen.", "Add a Discord webhook in the settings first."),
    ("too_long_for_discord", "Der Clip ist zu lang für {mb} MB (höchstens ca. {s} s). Bitte erst zuschneiden.",
     "The clip is too long for {mb} MB (about {s} s at most). Trim it first."),
    ("discord_too_big", "Der Clip ließ sich nicht unter {mb} MB bringen.", "Could not get the clip below {mb} MB."),
    ("gif_too_long", "Für ein GIF höchstens 15 Sekunden auswählen.", "Select at most 15 seconds for a GIF."),
    ("montage_need_two", "Für eine Montage mindestens zwei Clips auswählen.", "Select at least two clips for a montage."),
    ("vertical_suffix", "hochformat", "vertical"),
    ("hotkey_duplicate", "Zwei Aktionen haben denselben Hotkey.", "Two actions use the same hotkey."),
    ("update_title", "ClipTool-Update", "ClipTool update"),
    ("update_available", "Version {v} ist da – öffne ClipTool, um das Update zu bestätigen.",
     "Version {v} is out – open ClipTool to confirm the update."),
    ("updating", "ClipTool wird auf {v} aktualisiert …", "Updating ClipTool to {v} …"),
    ("update_failed", "Update fehlgeschlagen: {e}", "Update failed: {e}"),
    ("update_hash", "Download beschädigt (Prüfsumme stimmt nicht).", "Download is damaged (checksum does not match)."),
    ("updated", "ClipTool wurde auf {v} aktualisiert.", "ClipTool was updated to {v}."),
    ("blocked_title", "Aufnahme gesperrt", "Recording blocked"),
    ("blocked_text", "{game} sperrt sein Fenster gerade für jede Aufnahme (Anti-Cheat). Beende das Spiel ganz und starte es neu, dann nimmt ClipTool wieder auf.",
     "{game} blocks every recording of its window right now (anti-cheat). Quit the game and start it again, then ClipTool records again."),
    ("blocked_overlay", "Aufnahme gesperrt – Spiel neu starten", "Recording blocked – restart the game"),
    ("unblocked_overlay", "Die Aufnahme geht wieder", "Recording works again"),
    ("game_started", "{game} erkannt – Aufnahme läuft", "{game} detected – recording"),
    ("game_ended", "{game} beendet – Aufnahme gestoppt", "{game} closed – recording stopped"),
    // 2.5
    ("fx_none", "Keine Effekte zum Speichern.", "No effects to save."),
    ("fx_reverse_failed", "Rückwärts ließ sich nicht vorbereiten (zu wenig Platz für temporäre Dateien?): {e}",
     "Could not prepare the reverse part (not enough space for temporary files?): {e}"),
    ("edit_suffix", "bearbeitet", "edit"),
    ("bestof_label", "Woche {w}", "Week {w}"),
    ("bestof_title", "Best-of der Woche", "Best-of of the week"),
    ("bestof_done", "Best-of {l} ist fertig – {n} Clips", "Best-of {l} is ready – {n} clips"),
    ("bestof_too_few", "Zu wenige Clips: Es braucht mindestens zwei Favoriten oder Auto-Clips aus den letzten 7 Tagen.",
     "Not enough clips: it needs at least two favorites or auto clips from the last 7 days."),
    ("bestof_busy", "Ein Best-of wird gerade erstellt.", "A best-of is being made right now."),
    ("phone_nothing", "Nichts ausgewählt.", "Nothing selected."),
    ("phone_no_network", "Kein Heimnetz gefunden. Ist der PC mit dem WLAN oder LAN verbunden?",
     "No home network found. Is the PC connected to Wi-Fi or LAN?"),
    ("relay_bad_code", "Der Verbindungscode passt nicht zum Server (Schlüssel falsch).",
     "The connection code does not match the server (wrong key)."),
    ("delete_no_bin", "Dieser Ordner hat keinen Papierkorb. Lösch den Clip am PC.", "This folder has no recycle bin. Delete the clip on the PC."),
    ("delete_at_pc", "Am PC fragt Windows nach: Dort bestätigen.", "Windows is asking on the PC: confirm there."),
    ("relay_no_guests", "Der ClipTool-Server nimmt gerade keine PCs an.", "ClipTool's server takes no PCs right now."),
    ("relay_full", "Der ClipTool-Server ist gerade voll, es wird weiter versucht.", "ClipTool's server is full right now, trying again."),
    ("relay_unreachable", "Server nicht erreichbar", "Server not reachable"),
    ("push_best", "Highlight gespeichert: {t}", "Highlight saved: {t}"),
    ("push_clip", "Clip gespeichert: {t}", "Clip saved: {t}"),
    ("push_recap", "Rückblick fertig: {t}", "Recap ready: {t}"),
    ("push_session", "Session gespeichert: {t}", "Session saved: {t}"),
    ("phone_page_title", "Clips von ClipTool", "Clips from ClipTool"),
    ("phone_page_hint", "Tippe auf „Speichern“, um einen Clip aufs Handy zu laden.", "Tap “Save” to download a clip to your phone."),
    ("phone_save", "Speichern", "Save"),
    ("shorts_too_long", "YouTube Shorts dürfen höchstens 3 Minuten lang sein. Bitte erst zuschneiden.",
     "YouTube Shorts can be 3 minutes at most. Trim the clip first."),
    // 2.7
    ("marker_set", "Marker gesetzt", "Marker set"),
    ("marker_title", "Marker", "Marker"),
    ("hl_no_audio", "Der Clip hat keinen Ton.", "The clip has no sound."),
    ("music_invalid", "Das ist keine Musikdatei (MP3, M4A, WAV, OGG oder FLAC).", "This is not a music file (MP3, M4A, WAV, OGG or FLAC)."),
    ("image_invalid", "Das ist kein Bild (PNG oder JPG).", "This is not a picture (PNG or JPG)."),
    ("file_too_big", "Die Datei ist zu groß.", "The file is too big."),
    ("model_hash", "Das Sprachmodell ist beschädigt angekommen (Prüfsumme stimmt nicht). Bitte noch einmal versuchen.",
     "The speech model arrived damaged (checksum does not match). Please try again."),
    ("model_missing", "Das Sprachmodell fehlt noch.", "The speech model is not downloaded yet."),
    ("sub_none", "Keine Sprache erkannt.", "No speech found."),
    // 2.8
    ("buffer_ram", "Puffer im RAM", "buffer in memory"),
    ("buffer_disk", "Puffer auf der Festplatte", "buffer on disk"),
    ("part_suffix", "Teil", "part"),
    ("session_title", "Session", "Session"),
    ("session_started", "Session-Aufnahme läuft", "Session recording started"),
    ("session_saved", "Session gespeichert: {name}", "Session saved: {name}"),
    ("session_failed", "Die Session ließ sich nicht fertig speichern. Die Rohdatei liegt hier: {e}",
     "The session could not be finished. The raw file is here: {e}"),
    ("session_stopping", "Session wird gespeichert …", "Saving the session …"),
    ("stream_title", "Live-Stream", "Live stream"),
    ("recap_prefix", "Rückblick", "Recap"),
    ("recap_title", "Session-Rückblick", "Session recap"),
    ("recap_done", "{game}: Dein Rückblick ist fertig (Hochformat, für TikTok und Shorts)", "{game}: your recap is ready (vertical, for TikTok and Shorts)"),
    ("recap_none", "Zu wenige Clips für einen Rückblick (mindestens zwei).", "Too few clips for a recap (at least two)."),
    ("remote_saving", "Clip wird gespeichert …", "Saving the clip …"),
    ("remote_shot", "Screenshot gespeichert", "Screenshot saved"),
    ("remote_replay", "Replay läuft am PC", "Replay is playing on the PC"),
    ("remote_rec_on", "Aufnahme startet", "Recording starts"),
    ("remote_rec_off", "Aufnahme gestoppt", "Recording stopped"),
    ("remote_session", "Session umgeschaltet", "Session switched"),
    ("remote_stream", "Live umgeschaltet", "Live switched"),
    ("stream_unreachable", "Der Server ist nicht erreichbar. Stimmen Adresse und Internet?", "The server cannot be reached. Are the address and the internet OK?"),
    ("stream_dropped", "Der Server hat die Verbindung getrennt (falscher Schlüssel oder Netz weg?)", "The server closed the connection (wrong key or network gone?)"),
    ("stream_bad_server", "Die Server-Adresse muss mit rtmp:// oder rtmps:// beginnen.", "The server address must start with rtmp:// or rtmps://."),
    ("stream_bad_key", "Der Stream-Schlüssel enthält Zeichen, die nicht gehen (Leerzeichen, |, [ oder ]).", "The stream key has characters that do not work (spaces, |, [ or ])."),
    ("stream_live", "Du bist live", "You are live"),
    ("stream_ended", "Live-Stream beendet", "Live stream ended"),
    ("stream_failed", "Verbindung zum Live-Stream verloren: {e}", "Lost the connection to the live stream: {e}"),
    ("stream_no_key", "Trag zuerst deinen Stream-Schlüssel in den Einstellungen ein.", "Enter your stream key in the settings first."),
    ("replay_title", "Sofort-Replay", "Instant replay"),
    ("share_title", "Teilen-Link", "Share link"),
    ("share_too_big", "Der Clip ist zu groß zum Hochladen (höchstens {mb} MB).", "The clip is too big to upload (at most {mb} MB)."),
    ("share_failed", "Hochladen fehlgeschlagen: {e}", "Upload failed: {e}"),
    // 2.16
    ("fx_too_many", "Zu viele Effekte: höchstens {n} (davon {s} Sticker und {a} Töne), dazu {t} Texte.",
     "Too many effects: at most {n} ({s} stickers and {a} sounds among them), plus {t} texts."),
    ("fx_too_long", "Das sind zu viele Effekte auf einmal. Bitte in zwei Schritten speichern.",
     "These are too many effects at once. Please save them in two steps."),
    ("model_loading", "Das Sprachmodell wird gerade schon geladen.", "The speech model is already being downloaded."),
    // 2.19
    ("session_no_room", "das Laufwerk der Clips ist fast voll", "the drive of the clips is nearly full"),
    ("session_too_slow", "das Laufwerk der Clips kam nicht mehr mit", "the drive of the clips could not keep up"),
    ("session_ended", "Die Session endet hier ({e}). Was bis jetzt aufgenommen ist, wird gespeichert.",
     "The session ends here ({e}). What was recorded so far is being saved."),
    ("session_raw", "Für das MP4 der Session fehlt der Platz: Es braucht {gb} GB frei. Die Aufnahme bleibt als TS-Datei (spielt z. B. in VLC): {path}",
     "There is no room for the MP4 of the session: it needs {gb} GB free. The recording stays a TS file (plays in VLC, say): {path}"),
    ("session_start_no_room", "Für eine Session ist auf dem Laufwerk der Clips zu wenig Platz frei ({gb} GB).",
     "There is too little room on the drive of the clips for a session ({gb} GB free)."),
];
