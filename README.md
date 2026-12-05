# ClipTool

Clipping-App für Games unter Windows. ClipTool nimmt im Hintergrund auf, während du spielst. Mit einem Hotkey (Standard **Alt + F8**) speicherst du die letzten 30 Sekunden als MP4.

*English below.*

![ClipTool: Clips](docs/screenshots/de/clips.webp)

## Download

**[Download-Seite](https://lolfa0506.github.io/ClipTool/)** · **[Neueste Version herunterladen](../../releases/latest)**: `ClipTool-Setup-….exe` aus den Releases starten.

- Windows zeigt vermutlich „Der Computer wurde durch Windows geschützt", weil die App nicht kostenpflichtig signiert ist. Klick auf **Weitere Informationen** und dann auf **Trotzdem ausführen**.
- Im Installer „Nur für mich installieren" wählen, dann ist kein Admin nötig. FFmpeg ist enthalten. Fehlt WebView2, lädt der Installer es nach.
- Voraussetzungen: Windows 10 oder 11, 64 Bit.

## Funktionen

- **Spiele automatisch erkennen:** Die Aufnahme startet mit dem Spiel und stoppt, wenn es beendet wird. Erkannt werden bekannte Spiele, alles aus Steam, Epic, Riot, Xbox, GOG, EA, Ubisoft und Battle.net, und Programme im Vollbild.
- **Replay-Buffer:** Aufgenommen wird auf der Grafikkarte (NVIDIA NVENC, AMD AMF, Intel Quick Sync, sonst Prozessor). Das kostet kaum FPS. Ein Clip ist nach etwa 1 s gespeichert, ohne Neu-Kodierung.
- **Ton:** Spiel-Sound und Mikrofon, gemischt, mit eigener Lautstärke pro Quelle.
- **Automatisch:** Aufgenommen wird der Monitor, auf dem das Spiel läuft. Die Bitrate passt sich an Bildrate und Auflösung an. Clips heißen nach dem Spiel, z. B. `VALORANT_2026-11-28_21-40-12.mp4`.
- **Galerie und Player:** Vorschaubilder, Suche, Filter nach Spiel. Bildgenauer Zuschnitt, Kopieren zum Einfügen in Discord.
- **Sprachen:** Deutsch und Englisch. **Designs:** Wie Windows, Dunkel, Hell, OLED, Nord, dazu eine eigene Akzentfarbe und ein eigenes Hintergrundbild.
- **Automatische Kill-Clips** in CS2, League of Legends und VALORANT (wählbar: 1K bis Ace, Knife in CS2), **Screenshot-Hotkey**, **zweiter Hotkey** für lange Clips.
- **Exporte:** für Discord unter 10 MB, Hochformat 9:16, GIF, Montage. **An Discord senden** per Webhook.
- **Favoriten, Tags, Sortierung**, automatisches Aufräumen alter Clips, Hinweis im Spiel beim Speichern.
- **Bearbeiten:** Zeitlupe, Zoom und Text (auch Untertitel aus .srt-Dateien), mit Live-Vorschau im Player.
- **Best-of der Woche:** Jeden Montag eine Montage aus Favoriten und Auto-Clips der Vorwoche.
- **Aufs Handy:** QR-Code scannen und Clips im selben WLAN aufs Handy laden, ohne Cloud.
- **Hochladen:** Clip für YouTube, YouTube Shorts oder TikTok (9:16) vorbereiten; die Upload-Seite öffnet sich, der Clip ist schon kopiert.
- **Marker:** Ein Hotkey (Standard **Alt + F5**) merkt sich die Stelle; im Player springst du mit **M** hin.
- **Highlights:** ClipTool findet laute Momente in einem Clip und schlägt sie als Ausschnitt vor, in jedem Spiel.
- **Wasserzeichen:** Name oder Bild in einer Ecke, auf allen Exporten (die Original-Clips bleiben, wie sie sind).
- **Montagen mit Musik:** Übergänge (Überblenden, Weiß-Blitz, Zoom, Schieben, Kreis, abwechselnd) und eigene Musik, die bei lauten Spielmomenten kurz leiser wird.
- **Statistik:** Clips pro Woche, Aces und 4Ks pro Spiel, Speicher und bester Clip des Monats.
- **Ton getrennt:** Spiel und Stimme im Editor einzeln lauter oder leiser (bei getrennten Tonspuren).
- **Automatische Untertitel:** Spracherkennung (whisper.cpp in FFmpeg) direkt auf dem PC; das Sprachmodell (148 MB) wird beim ersten Mal geladen.
- **Puffer im Arbeitsspeicher:** Der Replay-Puffer liegt im RAM statt auf der SSD, wenn genug da ist.
- **Ton pro App:** Im Mixer bestimmst du, welche Apps im Clip zu hören sind und wie laut: neben dem Spiel zum Beispiel Discord, Spotify oder der Browser, jede mit eigenem Regler und Pegelanzeige. Alle anderen bleiben draußen. Auf Wunsch jede Quelle als eigene Tonspur.
- **Rauschfilter** fürs Mikrofon, **HDR** richtig aufgenommen, **Leistungsprofile** (Leistung, Ausgewogen, Qualität).
- **Sessions:** Ganze Spiel-Sessions aufnehmen, per Knopf, Hotkey oder automatisch.
- **Live-Stream** zu Twitch, YouTube oder einem eigenen Server, während die Clips weiterlaufen.
- **Sofort-Replay:** Die letzten Sekunden klein über dem Spiel abspielen (Standard **Alt + F12**).
- **Editor-Extras:** Tempo bis 4× mit weichen Rampen, Rückwärts, Sticker und Emojis, Sound-Effekte (Airhorn, Hitmarker …).
- **Teilen-Link:** Clip hochladen und den Link kopieren, ohne Konto.
- **Stream-Overlays:** Twitch-Chat, Hinweise zu Abos, Raids und Bits sowie ein eigener Text direkt im Stream.
- **Leistungsdaten:** FPS, Frametimes, CPU und GPU zu jedem Clip als Kurve im Player.
- **Clutch-Erkennung** in VALORANT: „Clutch 1v3“ statt nur „3K“.
- **Session-Rückblick:** Nach jedem Spiel ein 60-Sekunden-Video der besten Momente im Hochformat.
- **Montage im Takt:** Schnitte und Zooms auf den Beats deiner Musik.
- **Speicher sparen:** Alte Clips automatisch in AV1, etwa 75 % kleiner bei gleichem Bild.
- **Handy als Fernbedienung:** QR-Code scannen, dann Clip, Session und Live vom Handy aus.

| Editor | Statistik |
|---|---|
| ![Editor](docs/screenshots/de/editor.webp) | ![Statistik](docs/screenshots/de/stats.webp) |

## Projekt

| Ordner | Inhalt |
|---|---|
| [`rust/`](rust/README.md) | **Version 2**: Rust + Tauri, aktuell |
| `cliptool/`, `main.py` | Version 1: Python + Qt, nicht mehr weiterentwickelt ([Doku](PYTHON-V1.md)) |

Bauen (Version 2): siehe [rust/README.md](rust/README.md), kurz `.\rust\build.ps1`.

Das mitgelieferte FFmpeg steht unter GPLv3 (siehe `rust/packaging/LIZENZEN.txt`).

---

## English

ClipTool records in the background while you play. Press a hotkey (default **Alt + F8**) to save the last 30 seconds as an MP4.

**[Download the latest version](../../releases/latest)** and run `ClipTool-Setup-….exe`. If Windows says "Windows protected your PC", click **More info** → **Run anyway** (the app is not signed with a paid certificate). Choose "Install for me only", so no admin rights are needed. Requires Windows 10 or 11, 64-bit.

Features: automatic game detection (recording starts and stops with the game), GPU encoding, game sound and microphone, automatic monitor and bitrate, automatic kill clips (VALORANT, CS2, League of Legends), clip gallery with player and frame-accurate trimming, slow motion, zoom and text, automatic subtitles (speech recognition on your PC), separate levels for game and voice, markers, loud-moment highlights, montages with transitions and music, a weekly best-of, statistics, a watermark on exports, exports for Discord, TikTok and YouTube, sending clips to your phone over Wi-Fi, German and English, five themes with your own accent color and background picture. New in 2.9: stream overlays (Twitch chat, alerts, own text), performance graphs per clip, clutch detection in VALORANT, a session recap after every game, montages cut on the beat, AV1 archiving of old clips, and the phone as a remote control. New in 2.8: replay buffer in memory, sound per app (game and voice chat only, each on its own track), microphone noise filter, correct HDR capture, performance profiles, whole-session recording, live streaming to Twitch or YouTube, an instant replay over the game, speed ramps, reverse, stickers and sound effects in the editor, and share links.

![ClipTool editor](docs/screenshots/en/editor.webp)
