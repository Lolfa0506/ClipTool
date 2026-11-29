# ClipTool 2 (Rust)

Die Rust-Version von ClipTool. Funktion und Aussehen wie Version 1 (Python), aber deutlich kleiner:

| | Python 1.0 | Rust 2.0 |
|---|---|---|
| Installer | 106 MB | 64 MB |
| App ohne FFmpeg | ca. 165 MB | 7,4 MB |

Einstellungen (`%APPDATA%\ClipTool\config.json`) und der Clip-Ordner bleiben gleich. Der Installer hat dieselbe App-ID und ersetzt eine installierte 1.x-Version direkt.

## Neu in 2.3

- **Hotkeys:** Alt+F8 Clip, Alt+F6 langer Clip (Länge einstellbar), Alt+F7 Screenshot (`Clips\Screenshots`).
- **Automatische Kill-Clips** (`events.rs`): CS2 über Game State Integration (ClipTool legt `gamestate_integration_cliptool.cfg` im CS2-cfg-Ordner an, Port 27532), League of Legends über die Live Client Data API (Port 2999). Kills kurz hintereinander werden ein Clip mit dem besten Namen (z. B. „Ace“, „Pentakill“).
- **Auswahl pro Spiel**, welche Momente ein Auto-Clip werden: CS2 Knife/1K/2K/3K/4K/Ace, LoL Kill/Double/Triple/Quadra/Penta. Kills einer Runde (CS2) bzw. eines Multikill-Fensters (LoL) zählen zusammen; der Clip beginnt 6 s vor dem ersten Kill. **VALORANT** (`valorant.rs`) hat keine Kill-Schnittstelle: ClipTool liest dort wie Medal den Killfeed am Bildschirm (eigene kleine Fensteraufnahme oben rechts, Windows-Texterkennung, eingetragener Riot-Name; links = Kill, rechts = Tod), das Rundenende kommt aus `ShooterGame.log`. Kein Zugriff auf das Spiel selbst. Streamer-Modus muss aus sein.
- **Numpad-Tasten als Hotkey**, unabhängig von NumLock (Low-Level-Hook per Scancode).
- **Nur das Spielfenster** aufnehmen (`gfxcapture`, Windows Graphics Capture); fällt bei Problemen auf den Monitor zurück.
- **Getrennte Tonspuren:** Spur 1 Mix, Spur 2 Spiel, Spur 3 Mikrofon.
- **Overlay im Spiel** (`overlay.rs`): kleine Meldung oben rechts, nimmt nie den Fokus.
- **Exporte** (`exports.rs`): für Discord unter 10 MB (wird gleich kopiert), Hochformat 9:16 mit wählbarem Ausschnitt, GIF, Montage mit Überblendungen.
- **An Discord senden** über einen Webhook (`share.rs`).
- **Bibliothek** (`library.rs`): Favoriten, Tags, Sortierung, Mehrfachauswahl, Hover-Vorschau; automatisches Aufräumen nach Alter oder Ordnergröße (Favoriten bleiben, alles in den Papierkorb).
- **Download-Seite** in `docs/` für GitHub Pages; das Release enthält den Installer zusätzlich als `ClipTool-Setup.exe` (fester Link).

## Neu in 2.1

- **Spiele automatisch erkennen** (`games.rs`): Die Aufnahme startet, sobald ein Spiel im Vordergrund ist, und stoppt, wenn der Prozess endet. Erkannt werden bekannte Spiele (Liste nach Exe-Name), alles aus Launcher-Ordnern (Steam, Epic, Riot, Xbox, GOG, EA, Ubisoft, Battle.net) und Programme, die ihren Monitor ganz füllen (außer Browser, Player und andere Alltags-Apps). Stoppt man selbst, startet sie für dieses Spiel nicht wieder.
- **Monitor automatisch:** Aufgenommen wird der Monitor, auf dem das Spiel läuft (`display.rs`, DXGI-Ausgaben wie bei ddagrab).
- **Bitrate automatisch:** Obergrenze aus Bildrate und Auflösung, z. B. 1080p60 = 40, 1080p144 = 80, 1440p60 ≈ 60 Mbit/s.
- **Sprache:** Deutsch, Englisch oder wie Windows (`i18n.rs` für Tray, Meldungen und Fehler, Tabelle in `ui/app.js` für die Oberfläche).
- **Designs:** Wie Windows, Dunkel, Hell, OLED, Nord. Neues, ruhigeres Layout.
- **Für Laptops:** Hängt der Bildschirm an einer anderen GPU als NVENC, nimmt die App automatisch den Umweg über den Arbeitsspeicher.

## Aufbau

- **Backend (Rust, `src-tauri/src`)**
  - `recorder.rs`: ffmpeg mit `ddagrab` + NVENC, 2-s-Segmente, Clip speichern ohne Neu-Encoding, Encoder-Wahl mit Cache.
  - `audio.rs`: Spiel-Sound (WASAPI-Loopback über `cpal`) + Mikrofon, gemischt nach Wanduhr-Takt, per Pipe an ffmpeg.
  - `hotkey.rs`: globaler Hotkey über `RegisterHotKey`.
  - `media.rs`: Dauer, Vorschaubild, bildgenauer Zuschnitt.
  - `util.rs`: Spielname aus dem Vordergrundfenster, Job Object (ffmpeg endet mit der App), Papierkorb, Datei in die Zwischenablage.
  - `main.rs`: Tauri-Befehle, Tray, Single-Instance, Benachrichtigungen, Autostart.
- **Oberfläche (`ui/`)**: HTML/CSS/JS in WebView2 (in Windows eingebaut). Videos spielen über das Tauri-Asset-Protokoll direkt im `<video>`-Element.

## Bauen

Voraussetzungen (einmalig):

```powershell
winget install Rustlang.Rustup
```
```powershell
winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```
```powershell
winget install Gyan.FFmpeg
```
```powershell
winget install JRSoftware.InnoSetup
```

App und Installer bauen:

```powershell
.\rust\build.ps1
```

Ergebnis: `rust\dist\ClipTool-Setup-2.0.0.exe`. Die App selbst liegt in `rust\src-tauri\target\release\cliptool.exe` und sucht FFmpeg im Unterordner `ffmpeg\` neben der Exe, dann im PATH und bei winget.

## Neue Version veröffentlichen (Update für alle)

```powershell
.\rust\release.ps1 -Version 2.3.0 -Notes "Was neu ist", "Was behoben ist"
```

Das Skript erhöht die Versionsnummer, baut App und Installer, committet, setzt den Tag, pusht und legt das GitHub-Release an (Installer + ZIP). GitHub veröffentlicht für jede Datei eine SHA-256-Prüfsumme.

Installierte ClipTools (ab 2.2.0) sehen das Release beim nächsten Start bzw. innerhalb von 6 Stunden:

- `updater.rs` fragt `api.github.com/repos/Lolfa0506/ClipTool/releases/latest` ab und vergleicht die Version.
- Der Installer wird nach `%TEMP%\ClipTool-Update` geladen und nur gestartet, wenn seine SHA-256 zur Angabe von GitHub passt.
- Installiert wird erst nach Bestätigung: Die App zeigt einen Dialog „Update auf Version X" mit den Neuerungen (Jetzt aktualisieren / Später). Nach „Später" bleibt der Hinweis unten links.
- Der Installer läuft still mit `/UPDATE=1`, ersetzt die App und startet sie mit `--updated` neu. Bei einer Installation unter `Program Files` fragt Windows einmal per UAC.

## Tests

Die Oberfläche lässt sich automatisch steuern: Mit der Umgebungsvariable `CLIPTOOL_DEVTOOLS_PORT=9333` öffnet WebView2 einen lokalen DevTools-Port. Ohne diese Variable ist der Port zu.

Updater testen: `CLIPTOOL_FAKE_VERSION=2.0.0` lässt die App sich für älter halten. `CLIPTOOL_UPDATE_DRYRUN=1` lädt und prüft das Update, startet den Installer aber nicht.
