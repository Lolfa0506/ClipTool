# ClipTool 1 (Python)

> Ältere Version. Die aktuelle Version 2 (Rust) liegt in [`rust/`](rust/README.md) und ersetzt diese beim Installieren.

Clipping-App für Games unter Windows. Nimmt im Hintergrund ständig auf (Replay-Buffer) und speichert per Hotkey die letzten Sekunden als MP4. Mit Clip-Galerie, Player und Zuschnitt.

## Installieren

`dist\ClipTool-Setup-1.0.0.exe` ausführen. Kein Admin nötig, Python und FFmpeg sind enthalten.

- Startmenü-Eintrag, optional Desktop-Verknüpfung und Autostart
- Deinstallieren über *Windows-Einstellungen → Apps*. Gespeicherte Clips bleiben erhalten.

## Benutzen

- **Alt+F8** speichert die letzten 30 Sekunden (Hotkey und Länge einstellbar). Ein kurzer Ton bestätigt.
- Clips landen in `%USERPROFILE%\Videos\Clips`, Dateiname = Spiel + Zeit, z. B. `VALORANT_2026-11-28_21-40-12.mp4`.
- **Clips**: Galerie mit Vorschaubild, Suche, Filter nach Spiel. Rechtsklick für Kopieren, Umbenennen, Löschen. Kacheln lassen sich direkt in Discord oder den Explorer ziehen.
- **Player**: Doppelklick auf einen Clip. Leertaste = Play/Pause, ←/→ = 5 s, `,`/`.` = Einzelbild.
- **Zuschneiden**: Griffe an der Zeitleiste ziehen oder `I` (Start) / `O` (Ende) drücken, dann *Zuschnitt speichern*. Ergebnis ist ein neuer Clip `…_schnitt.mp4`, bildgenau geschnitten.
- Fenster schließen = App läuft im Tray weiter. Beenden per Rechtsklick auf das Tray-Icon.

## Wie es funktioniert

```
ddagrab (Desktop Duplication, GPU) ──► NVENC ─┐
WASAPI Loopback (Spiel-Sound) ─┐              ├─► ffmpeg ─► 2-s-Segmente (.ts) im Buffer-Ordner
Mikrofon ──────────────────────┴─► Mixer ─────┘                 │
                                                       Hotkey ─► Segmente zusammenfügen (ohne Neu-Encoding) ─► MP4
```

- Bild wird auf der Grafikkarte kodiert (NVENC / AMF / Quick Sync, sonst CPU). Kostet kaum FPS.
- Spiel-Sound und Mikrofon werden in Python gemischt (48 kHz Stereo). Gemessener A/V-Versatz: ca. 4 ms.
- Buffer: `%LOCALAPPDATA%\ClipTool\buffer`, alte Segmente werden laufend gelöscht.
- Beim Hotkey wartet die App, bis das laufende Segment fertig ist (max. 2 s). So ist der Moment des Tastendrucks sicher im Clip. Clip-Länge wird auf 2-s-Schritte aufgerundet.
- Einstellungen: `%APPDATA%\ClipTool\config.json`. Logs: `cliptool.log` und `ffmpeg.log` im selben Ordner.

## Grenzen

- Spiele im exklusiven Vollbild werden meist erfasst, aber nicht immer. Bei schwarzem Bild im Spiel „Randloses Fenster" wählen.
- Läuft ein Spiel als Administrator, kommt der Hotkey dort nicht an. Dann ClipTool auch als Admin starten.
- Kopiergeschützte Inhalte (z. B. Netflix im Browser) erscheinen schwarz.

## Entwickeln

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements-dev.txt
.\.venv\Scripts\python.exe main.py
```

Braucht FFmpeg im PATH oder per `winget install Gyan.FFmpeg`.

**Installer bauen:** `.\build.ps1` (braucht zusätzlich Inno Setup 6: `winget install JRSoftware.InnoSetup`). Ergebnis: `dist\ClipTool\` (App-Ordner) und `dist\ClipTool-Setup-<version>.exe`. Die Version steht in `cliptool/__init__.py`, `packaging/ClipTool.iss` und `packaging/version_info.txt`.

| Datei | Inhalt |
|---|---|
| `main.py`, `cliptool/app.py` | Start, Logging, Single-Instance, Qt-Setup |
| `cliptool/recorder.py` | ffmpeg-Prozess, Segment-Buffer, Clip speichern, Encoder-Wahl |
| `cliptool/audio.py` | Loopback- und Mikrofon-Capture, Mixer |
| `cliptool/hotkey.py` | globaler Hotkey (`RegisterHotKey`) |
| `cliptool/media.py` | Dauer, Vorschaubild, Zuschnitt |
| `cliptool/gui/` | Hauptfenster, Galerie, Player, Einstellungen, Theme |
| `ClipTool.spec`, `packaging/` | PyInstaller- und Inno-Setup-Konfiguration |

## Lizenz-Hinweis

Das mitgelieferte FFmpeg (Build von gyan.dev) steht unter GPLv3, PySide6/Qt unter LGPLv3. Für den eigenen Gebrauch ist das unproblematisch. Wer den Installer weitergibt, muss die Lizenzbedingungen beachten.
