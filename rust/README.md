# ClipTool 2 (Rust)

Die Rust-Version von ClipTool. Funktion und Aussehen wie Version 1 (Python), aber deutlich kleiner:

| | Python 1.0 | Rust 2.0 |
|---|---|---|
| Installer | 106 MB | 64 MB |
| App ohne FFmpeg | ca. 165 MB | 7,4 MB |

Einstellungen (`%APPDATA%\ClipTool\config.json`) und der Clip-Ordner bleiben gleich. Der Installer hat dieselbe App-ID und ersetzt eine installierte 1.x-Version direkt.

## Neu in 2.19.6

- **Keine Standbilder mehr, wenn das Spiel den Prozessor voll auslastet** (`recording_command`, `raise_reader_thread`): Im VALORANT-Clip eines Nutzers stand das Bild immer wieder bis zu 5 Sekunden still, der Ton lief weiter, und im Log stand alle paar Minuten „nothing to record for a while“. Laut den Leistungsdaten des Clips lief der Prozessor bei 100 %, die Grafikkarte nur bei 10–50 %. Die Threads des Spiels laufen mit erhöhter Priorität; das Aufnahme-FFmpeg lief mit normaler und bekam dann sekundenlang keine Zeit. Jetzt läuft es mit „Höher als normal“, wenn die Grafikkarte kodiert (es braucht dabei etwa 13 % eines Kerns bei 240 FPS). Die Threads in ClipTool, die seine Meldungen und den RAM-Puffer lesen, laufen ebenfalls höher: Eine volle Leitung hält FFmpeg sonst genauso an. Kodiert der Prozessor, bleibt FFmpeg bei normaler Priorität, damit es dem Spiel keine Zeit nimmt. Im Test (240 FPS, NVENC, 56 ausgelastete Threads höherer Priorität für 12 s) standen in einem 16-s-Clip vorher 4 bis 11 Sekunden still, jetzt höchstens 0,15 s.

## Neu in 2.19.5

- **Mehrere Clips auf einmal** (`toggleCheck`, `sendChosen`): Der neue Knopf „Mehrere auswählen“ oben in der Clip-Liste, ein Klick auf den Kreis oben rechts in einer Kachel oder Strg/Umschalt + Klick startet die Auswahl. Umschalt + Klick wählt alle Kacheln dazwischen, Strg+A alle, die die Suche und die Filter gerade zeigen; Esc beendet die Auswahl. Die Leiste unten hat „Senden“ mit Kopieren (alle Dateien auf einmal in die Zwischenablage, `copy_clips`), Für Discord (jeder Clip unter 10 MB, dann alle kopiert), An Discord senden (mit Webhook), Link zum Teilen (ein Link pro Clip, alle zusammen kopiert) und Aufs Handy; dazu Montage und Löschen. Was bei einem Clip nicht klappt, steht am Ende in einem Dialog; die anderen laufen weiter.
- **Gewählter Encoder kaputt: trotzdem Aufnahme** (`encoder_order`): War in den Einstellungen ein Encoder fest gewählt, der auf dem PC nicht geht (z. B. NVENC mit zu altem Treiber), nahm ClipTool gar nicht auf; im Log eines Nutzers anderthalb Stunden lang. Jetzt probiert ClipTool danach die anderen wie bei „Automatisch“ und sagt einmal, mit welchem es aufnimmt. Beim nächsten Spiel kommt der gewählte wieder zuerst (`forget_failures`); eine Antwort, die beim Test nur zu lange dauerte, wird nicht auf Dauer gespeichert. Springt der Prozessor dabei ein, nimmt er immer H.264 auf (`recording_encoder`): HEVC und AV1 brauchen dort ein Vielfaches an Zeit.
- **Ältere PCs** (`cpu_limits`): Springt der Prozessor ein, richtet sich die Aufnahme nach seinen Threads: bis 4 Threads 30 Bilder pro Sekunde und 720 Zeilen mit der schnellsten Voreinstellung, bis 8 Threads 60 und 720, sonst 60 und 1080. Auch eine Monitor-Aufnahme wird dann verkleinert (nach dem Kopieren in den Speicher, `video_filter`). Die Meldung „Aufnahme mit dem Prozessor“ nennt die Bildrate nur noch, wenn sie wirklich sinkt.
- **Exporte neben einem Spiel** (`game_threads`, `calm`): Exporte, Schnitte, Effekte und Handy-Kopien mit dem Prozessor (libx264) nehmen, solange ein Spiel läuft, nur noch ein Viertel der Threads (mindestens 2). Vorher liefen sie auf allen Kernen und bremsten Spiel und Aufnahme, obwohl sie die niedrigste Priorität hatten.
- **Puffer bleibt bei 2 Pixeln** (`CaptureWatch::KEEP`): VALORANT ist 2 Pixel niedriger, solange ein anderes Programm vorne ist. Begann die Aufnahme so, startete sie neu, sobald das Spiel vorne war, und der Puffer war weg (im Log eines Nutzers bis zu 2 Minuten). Jetzt geschieht das nur noch in den ersten 30 Sekunden; danach läuft die Aufnahme weiter, das Bild wird um die 2 Pixel skaliert.
- **Weniger Neustarts nach Ladebildschirmen** (`Pace`): Zeigte ein Spiel eine Weile kein Bild (Ladebildschirm, Zwischensequenz) und holte die Aufnahme danach nur langsam auf, startete sie neu, und der Puffer war leer. Im Log eines Nutzers 138-mal an einem Nachmittag. Jetzt geschieht das höchstens 3-mal in 5 Minuten; danach holt die Aufnahme ohne Neustart auf. Das Log nennt den Grund.
- **Sitzungen in Teilen** (`SessionPart`): Startet die Aufnahme während einer Sitzung neu, gibt es nur am Ende eine Meldung, nicht eine pro Teil. Leere Teile werden gelöscht. Ein Teil, aus dem kein MP4 wird, bleibt als sichtbare `.ts`-Datei und wird nicht bei jedem Start erneut versucht. Endet die Aufnahme, während FFmpeg gerade ein Tonpaket schreibt, bleibt davon manchmal nur der Kopf übrig; daran scheiterte das ganze MP4 („Input packet too small“). Jetzt lässt ein letzter Versuch solche leeren Pakete weg (`DROP_EMPTY_AAC`).
- **Langsame PCs** (`start_locked`, `pick_encoder`): Bis das erste Stück da ist (höchstens 6 Sekunden), zählt ein Ende von FFmpeg als missglückter Start, und ClipTool probiert die Auswege. FFmpeg wird vor dem Encoder-Test einmal geladen. Geht gar kein Encoder, sagt ClipTool das sofort, statt alles mehrmals zu testen.
- **Fenster-Aufnahme** (`window_capture_works`): Unter Windows 10 vor 1903 nimmt ClipTool gleich den Monitor auf. Ein Fenster, das beim ersten Versuch noch entstand (ETS2 war 116 × 0 Pixel groß), wird mit jedem Encoder ein zweites Mal versucht.
- **HDR und Hochkant-Monitor** (`video_filter`, `recording_size`): Ein HDR-Bild verkleinert libplacebo auf der Grafikkarte. Bei einem hochkant gedrehten Monitor zählt die kurze Seite, das Bild wird nicht winzig.
- **FFmpeg-Log bleibt** (`keep_ffmpeg_log`): Hat FFmpeg Warnungen geschrieben, bleibt das Log vor einem Neustart als `ffmpeg.1.log` (das davor als `ffmpeg.2.log`).
- **Von Hand gestartet nach einem Fehler** (`toggle_recording_flow`): Ging der Start mit dem Spiel schief und startet man die Aufnahme dann selbst, endet sie mit dem Spiel wie sonst. Vorher nahm sie danach weiter den ganzen Monitor auf.
- **Kleine Bildschirme und fehlendes WebView2** (`build_window`, `tell_no_window`): Das Fenster ist nie größer als der Bildschirm (1366 × 768, 125 %). Lässt es sich gar nicht öffnen (meist fehlt die WebView2 Runtime), sagt ClipTool das in einem Fenster von Windows und nimmt über das Tray-Symbol weiter auf, statt ohne Wort zu enden.
- **Auswahl und Wiedergabe** (`renderGrid`, `shareLinks`, `video.onerror`): Häkchen gelten nur für Clips, die gerade zu sehen sind. Während gesendet wird, ändern Esc, Strg+A und Entf die Auswahl nicht. Links kopiert ClipTool selbst in die Zwischenablage (`copy_text`), auch wenn sein Fenster hinten ist. Ein Clip, den die Seite nicht abspielen kann (HEVC oder AV1 ohne Windows-Erweiterung), zeigt einen Hinweis und „Mit anderem Player öffnen“. Kopieren und Archiv überspringen Clips, die inzwischen gelöscht sind.
- **VALORANT** (`round_watch`): Ein Rundenende, das im Spiel-Log zweimal im selben Moment steht, zählt einmal. Der Spielmodus steht nur noch im Log, wenn er sich ändert.

## Neu in 2.19.4

- **Aufnahme mit NVIDIA auch bei älterem Treiber** (`ffmpeg.ps1`): ClipTool liefert FFmpeg 8.1.1 mit statt 9.1. Die FFmpeg-Builds von gyan.dev seit Juni 2026 (8.1.2, 9.x) brauchen für NVENC den NVIDIA-Treiber 610 oder neuer. Mit einem älteren Treiber nahm ClipTool still mit dem Prozessor auf, und Clips aus VALORANT ruckelten (etwa 28 statt 60 Bilder pro Sekunde, Lücken bis 0,6 s). 8.1.1 braucht nur Treiber 570; ab 610 hätten GeForce GTX 900 und 1000 (Treiber nur bis 580) NVENC nie nutzen können. `build.ps1`, `msix.ps1` und der Release-Workflow holen es über `ffmpeg.ps1` (GitHub, GyanD/codexffmpeg) und prüfen die Prüfsumme.
- **Was 8.1.1 nicht kann, macht ClipTool anders:** Bewegte WebP-Bilder (Sticker, Wasserzeichen, Hintergrund) wandelt die Seite vor dem Hochladen in ein PNG ihres ersten Bildes (`stillPicture`); mehr behielt ClipTool davon nie. Der Zoom-Puls in Montagen legt das größere Bild per `overlay` mittig über das Bild (`zoom_pulses`); `crop` schnitt mit 8.1.1 von der oberen linken Ecke aus.
- **Hinweis bei zu altem Treiber** (`nvidia_driver_needed`): Lehnt NVENC den Treiber ab, sagt die Meldung „Aufnahme mit dem Prozessor“, dass der NVIDIA-Treiber zu alt ist und welche Version nötig ist. Auch das Log nennt sie.
- **Leichter, wenn der Prozessor einspringen muss** (`recording_size`, `video_args`): Funktioniert kein Encoder der Grafikkarte, nimmt ClipTool Spielfenster mit höchstens 1080 Zeilen auf (auf der Grafikkarte verkleinert) und mit einer schnelleren Voreinstellung (x264 `superfast` statt `veryfast`, bei „Leistung“ `ultrafast`). So bleibt mehr Prozessor für das Spiel. Wer in den Einstellungen selbst den Prozessor wählt, bekommt alles wie bisher.

## Neu in 2.19.3

- **Sessions füllen die Platte nicht mehr** (`recorder::Part`, `session_has_room`): Eine Session schreibt nur weiter, solange auf dem Laufwerk der Clips neben ihrer Rohdatei noch 3 GiB frei sind (`buffer::DISK_RESERVE`). Dann endet sie mit der Meldung „Die Session endet hier (das Laufwerk der Clips ist fast voll)“, und das MP4 wird wie sonst gespeichert. Vorher schrieb sie, bis die Platte voll war. Das MP4 braucht aber noch einmal so viel Platz und scheiterte dann; übrig blieben versteckte Rohdateien mit Dutzenden GB.
- **Ohne Platz für das MP4 bleibt die Rohdatei, sichtbar** (`finish_session`): Fehlt der Platz (Größe der Rohdatei plus 1 GiB), versucht ClipTool die Umwandlung gar nicht erst. Die Rohdatei heißt dann wie das MP4, nur mit `.ts` (spielt z. B. in VLC), und eine Meldung sagt, wie viel Platz nötig ist und wo sie liegt. Beim Start wird sie nicht mehr jedes Mal neu versucht; jeder Versuch füllte die Platte kurz bis auf 0 Byte.
- **Keine Session ohne Platz:** Sind auf dem Laufwerk der Clips weniger als 4 GiB frei, beginnt keine Session, und ClipTool sagt das. Alle Prüfungen zählen den Platz mit, den MP4s gerade entstehender Sessions noch brauchen (`FINISHING_BYTES`), etwa nach einem Neustart der Aufnahme mitten in einer Session.
- **Endet eine Session von selbst, sagt ClipTool warum:** Laufwerk fast voll, weg oder zu langsam; danach kommt wie sonst „Session gespeichert“. Vorher hieß es bei einem Schreibfehler „ließ sich nicht fertig speichern“ mit dem Fehlertext statt eines Pfads, auch wenn das MP4 gespeichert wurde, und bei einem zu langsamen Laufwerk kam gar kein Grund.

## Neu in 2.19.2

- **Ruhigeres Protokoll bei gesperrtem Mikrofon** (`audio::open_device`): Lässt Windows ClipTool nicht ans Mikrofon, versucht ClipTool es weiter alle 20 s, schreibt aber nicht mehr jedes Mal „audio buffer of 100 ms … with the default one“ ins Log (vorher gut 180 Zeilen pro Stunde). Diese Zeile kommt nur noch, wenn der Standardpuffer geht; der Fehler selbst steht einmal drin.
- **Neustarts nennen ihren Grund:** Startet die Aufnahme neu, weil Einstellungen geändert wurden, steht „settings changed, restarting recording“ im Log. Wird ein Neustart aufgeschoben, weil der letzte erst Sekunden her ist, heißt es nicht mehr fälschlich „too many restarts“.

## Neu in 2.19.1

- **Kein Standbild mehr ohne Encoder der Grafikkarte** (`recorder::recording_fps`): Funktioniert bei „Encoder: Automatisch“ keiner der Grafikkarte (NVENC, AMF, Quick Sync), kodiert der Prozessor. Er nimmt jetzt mit höchstens 60 FPS auf, auch wenn mehr eingestellt sind. Bei 240 FPS kam libx264 neben dem Spiel nicht hinterher: hohe CPU- und RAM-Last, und die Clips bestanden fast nur aus Kopien desselben Bildes. ClipTool sagt das einmal pro Start („Aufnahme mit dem Prozessor“), der Status zeigt die echte Bildrate. Wer den Prozessor selbst wählt, behält seine Bildrate.
- **Warum ein Encoder nicht geht, steht im Log** (`run_with_reason`): was FFmpeg beim Test sagt, z. B. ein zu alter Grafiktreiber für NVENC. Der gewählte Encoder steht als `encoder: …` im Log.

## Neu in 2.19

- **Eigenes Design** (`ui/theme.js` `applyDesign`, Einstellungen → Allgemein → Design): Akzentfarbe (die des Farbschemas, acht vorgegebene oder eine freie, `accent_color`) und ein eigenes Hintergrundbild (`background`) mit „Bild abschwächen“ (0–95 %, `background_dim`) und „Unschärfe“ (0–40 px, `background_blur`). Das Bild wird mit FFmpeg auf höchstens 2560 px als JPEG gespeichert (`store_background`, `background-<ms>.jpg` im lokalen Ordner); Bilder, die keine Einstellung mehr nutzt, entfernt „Übernehmen“ und der Start (`cleanup_backgrounds`). Das Design steht auch im localStorage der Seite, damit es schon vor dem ersten Bild da ist.
- **Mixer neu gestaltet** (`ui/style.css`, `mixerStrip`): ein Pult mit den Gruppen „Spiel und Mikrofon“ und „Apps“, jede Leiste mit Symbol (das der Exe, `icons.rs`, `app_icons`; sonst ein Buchstabe in eigener Farbe), Name, dB, Skala, Stereo-Pegel, Fader mit Mischpult-Kappe und Knopf „Im Clip“/„Stumm“ über die ganze Breite. Passen nicht alle Leisten hinein, scrollt das Pult und „App hinzufügen“ bleibt am rechten Rand.
- **Ton:** Gerätenamen fragt ClipTool Windows selbst (`endpoint_list`): cpals `name()` beendete die App bei Geräten, deren Eigenschaften Windows nicht öffnen kann. Ein Limiter (`Limiter`) statt hartem Abschneiden, wenn Quellen zusammen zu laut sind. 100 ms Puffer bei Windows und MMCSS-Priorität für die Aufnahme-Threads (`audio_thread_priority`; cpal versucht das, gibt Windows aber die Thread-ID statt eines Handles). Die Pegel des Mixers liest ein eigener Thread (`meter_thread`), die Seite fragt ohne Fokus seltener.
- **Aufnahme:** Laptops mit NVIDIA, deren Bild auf der Prozessorgrafik läuft: erst NVENC mit Kopie und Spielfenster, bevor der ganze Monitor aufgenommen wird (vorher noch ein direkter Versuch: ein Fenster, das gerade erst entsteht, legt die Kopie nicht für die ganze Sitzung fest). Encoder-Tests mit Zeitlimit, ein Stopp beendet laufende Startversuche. Der Puffer auf der Platte passt sich dem freien Platz an (3 GiB Reserve, `buffer::disk_seconds`). Ein fälliger Auto-Clip zählt, bevor sein Thread läuft (`begin_save`): Beenden und Spielende warten auf ihn. Startet innerhalb der 20 s nach einem Spielende ein anderes Spiel, geht die Aufnahme an dieses, mit eigener Auto-Session. Screenshots bei minimiertem Spiel ohne 6 s Wartezeit.
- **Spielerkennung und Leistung:** Maximierte Fenster mit Titelleiste gelten nicht mehr als Vollbildspiel (zweiter Monitor ohne Taskleiste). Der Monitor des Spiels wird nur bei einem Wechsel neu über DXGI gesucht. Die Leistungsdaten versuchen eine verweigerte Desktop-Duplizierung immer seltener (bis 60 s). Exporte, die beim Spielstart laufen, bekommen die niedrigste Priorität (`util::calm_background`). Der RAM-Puffer wird beim Schließen des Fensters nicht mehr ausgelagert.
- **Archiv und Export:** Ein Clip, den ein anderes Programm offen hält, wird vorher erkannt und eine Stunde lang nicht wieder kodiert; ein fehlgeschlagener Check wird gemerkt. Eigene Exporte (Discord, Hochformat, Montagen, Best-of, Rückblicke) werden nicht archiviert. Vorschaubilder und Handy-Kopien bleiben nach dem Archivieren gültig. Effekt-Abschnitte stoßen auf die Millisekunde aneinander (kein doppeltes oder fehlendes Bild). Rückblicke zählen in der Statistik nicht als eigene Clips; der Text zur Discord-Grenze nennt die richtige Länge und Größe.
- **Weiteres:** Der Handy-Link nimmt die Adresse der Netzwerkkarte statt eines VPN, höchstens 24 Verbindungen (6 je Gerät). Hotkeys gelten als gleich, wenn sie dieselbe Taste sind („Ctrl+Alt+F9“ = „alt+ctrl+f9“). Dateien werden vor dem Hochladen auf ihre Größe geprüft. Rechtsklick in Textfeldern (Einfügen), „Gestern“ auch nach der Zeitumstellung, der Favoriten-Stern springt nicht mehr zurück. Ohne Hotkey für Clips (Backspace im Feld) kein leeres Tasten-Kästchen mehr und Hinweise ohne Lücke.

## Neu in 2.16.1

- **Kein Neustart der Aufnahme beim Raustabben** (`display::resized`, `in_front`): VALORANT ist 2 Pixel niedriger, solange ein anderes Programm vorn ist. 2.16 hielt das für eine neue Auflösung und fing die Aufnahme neu an, der Puffer war leer. Jetzt zählt nur eine echte Änderung (mehr als 0,4 %), und nur während das Spiel vorn ist. Begann die Aufnahme, während ein anderes Programm vorn war, wird ihre Größe einmal richtiggestellt.
- Muss die Aufnahme doch neu anfangen, wird ein fälliger Auto-Clip vorher gespeichert (`save_pending`). Kills, die noch kein Clip sind, zählen weiter.
- Ein totes Bild (Monitor umgeschaltet, Fenster weg) wird immer wieder neu gestartet, nicht nur dreimal in fünf Minuten.
- Nach einem anderen Vollbildprogramm ist das Spiel sofort wieder dran (vorher nach 12 Sekunden).

## Neu in 2.16

Weniger Arbeitsspeicher, weniger Platz auf der Platte, weniger Last neben dem Spiel, und eine Durchsicht der ganzen App auf Fehler.

**Arbeitsspeicher** (gemessen mit einem Testfenster: HEVC, Puffer auf der Platte, belegter eigener Speicher aller Prozesse)

| | 2.15.1 | 2.16 |
|---|---|---|
| im Infobereich | 330 MB | 4 bis 10 MB |
| Aufnahme 1280x720, 60 FPS | 556 MB | 218 MB (davon 204 MB FFmpeg mit Grafiktreiber und Encoder) |
| Aufnahme 1920x1080, 240 FPS | 576 MB | 301 MB (davon 288 MB FFmpeg) |

- **Das Fenster gibt es nur, solange man es braucht** (`make_window`, `rest_window` in `main.rs`): Jedes WebView2-Fenster bringt einen Browser mit. Geschlossen verschwindet es nach einer Minute, im Spiel nach 4 Sekunden, und kommt beim Öffnen in unter einer Sekunde an derselben Stelle zurück. Hat die Seite etwas zu verlieren (ungespeicherte Änderungen, laufender Export, offener Dialog), meldet sie das (`page_busy`) und bleibt. Stürzt der Browser ab, macht ClipTool ein neues Fenster.
- **Hinweis im Spiel** (`overlay.rs`): ein einfaches Fenster, selbst gezeichnet, nur solange es etwas zeigt. **Sofort-Wiederholung** (`replay.rs`): das Fenster entsteht erst beim Drücken und geht 45 Sekunden danach wieder.
- **Leistungsdaten** (`perf.rs`): Die Bildrate kommt aus der laufenden Aufnahme (ffmpeg nennt die Zeit jedes neuen Bilds) statt aus einer zweiten Bildschirmaufnahme. Die GPU-Temperatur kommt von Windows statt aus NVIDIAs Bibliothek. Zusammen 72 MB weniger. Nur wo ein ganzer Monitor aufgenommen wird, zählt weiter die Desktop Duplication.
- Puffer im Arbeitsspeicher: ohne den Verschnitt, nach der Aufnahme sofort frei, und nie mehr als der halbe Speicher des PCs. „Automatisch“ nimmt den Arbeitsspeicher nur noch für kleine Puffer (bis 400 MB).
- Rückwärts-Effekt, Montagen, Highlights und Recaps brauchen einen Bruchteil (10 s rückwärts in 1080p60: 159 statt 2014 MB).

**Platz auf der Platte**

- Der Puffer auf der Platte wird nach der Aufnahme gelöscht (vorher blieb er liegen).
- **„Platz sparen“** (`archive.rs`) verkleinert jetzt auch HEVC-Clips mit hoher Bitrate, auf Wunsch **direkt nach dem Spiel**, und merkt sich, was schon geprüft ist (vorher alle 10 Minuten alles von vorn). Ersetzt wird nur, was Bild für Bild vollständig und ohne einen Fehler gelesen wurde.
- Beim Speichern schreibt ClipTool jeden Clip nur noch einmal (`av1::index_args`: der Index bekommt vorher seinen Platz am Anfang). Vorher schrieb ffmpeg die ganze Datei ein zweites Mal.
- Aufgeräumt wird von selbst (`tidy`): Reste abgebrochener Läufe, der Installer nach einem Update, Vorschaubilder und Handy-Fassungen gelöschter Clips. Abgebrochene Sessions werden beim nächsten Start fertig gemacht.
- Der Installer lässt Windows FFmpeg komprimiert ablegen (108 statt 231 MB, startet genauso schnell).
- Einstellungen: eine Zeile zeigt, was ein Clip und der Puffer höchstens brauchen, mit „Platzsparend einstellen“.

**Flüssig**

- **Gleichmäßige Bilder** (`CAPTURE_RATE` in `recorder.rs`): Windows wurde bisher um genau so viele Bilder gebeten, wie aufgenommen werden, und ließ jedes weg, das einen Moment zu früh kam. Jetzt nimmt ClipTool alle Bilder des Spiels und sucht sie nach der Uhr aus. Doppelte Bilder in der Aufnahme (Testfenster, vorher → jetzt): 240 FPS 29 bis 35 % → 0,8 bis 14 % (je nach Lauf; genau so viele kommen schon doppelt vom Testfenster), 144 FPS 3,8 % → 0,6 %, 60 FPS aus einem Spiel mit 144 FPS 5,7 % → 0 %. Encoder, die die Bilder im Arbeitsspeicher brauchen (AMD, Intel, Prozessor), bekommen davor eine Auswahl, nur diese wird kopiert.
- Alles außer dem Aufnehmen und Speichern läuft mit niedriger Priorität und endet mit ClipTool (`util::background_command`, `util::run`). Recap, Best-of und „Platz sparen“ warten, bis kein Spiel läuft, und hören sofort auf, wenn eins startet.
- Lange Arbeiten laufen nicht mehr auf dem Faden des Fensters; große Clip-Listen kommen in Teilen.

**Behobene Fehler** (Auswahl)

- Ende einer Aufnahme, das niemand merkte: Fenster weg, Monitor umgeschaltet, PC im Standby. ffmpeg lief mit Ton allein weiter (`CaptureWatch`). Ändert das Spielfenster seine Größe, beginnt die Aufnahme neu statt abgeschnitten weiterzulaufen.
- HDR-Monitor mit Fensteraufnahme: startete alle 2 Sekunden neu. Nach einem Fehler wartet ClipTool jetzt immer länger, statt alle 2 Sekunden neu zu starten.
- Ein Programm, das nur kurz vorn ist (Launcher, Overlay), leert den Puffer nicht mehr.
- Auto-Clips: Endet das Spiel gleich nach dem Kill, wird der Clip trotzdem gemacht, mit dem Namen des Spiels. Nach einer Pause des Fensters (Alt+Tab) fängt die Aufnahme immer neu an, wenn sie hinterherhinkt, nicht nur dreimal in fünf Minuten.
- Live-Stream: kleiner als das Spiel ging mit NVIDIA gar nicht (`scale_d3d11` nimmt die Bilder seit ffmpeg 9 nicht), mit dem Prozessor hing der Start manchmal (Filter `fps`).
- Endete das Spiel, während die Aufnahme gerade startete, lief sie weiter.
- Ton: Mikrofon und Kopfhörer werden nach dem Umstecken wieder aufgenommen, ein später gestartetes Discord auch. Nach dem Standby belegt der Mischer nicht mehr Gigabytes.
- Ein kurzer Fehler des Grafiktreibers stellte für immer auf den Prozessor um.
- Hotkeys: Eine belegte Taste (F12 gehört immer Windows) wird mit dem anderen Programm geteilt. Wer die Auswahl einer Taste abbrach, hatte gar keine Hotkeys mehr.
- `library.json` und `config.json` (Favoriten, Einstellungen) überstehen Abstürze und Stromausfälle (`util::write_atomic`, Kopie daneben). Das automatische Aufräumen löscht nur noch, wo es einen Papierkorb gibt.
- Zwei Clips in derselben Sekunde überschrieben sich. Beim Beenden wird auf einen Clip gewartet, der gerade gespeichert wird, und ein fälliger Auto-Clip noch gemacht.
- Clip-Ordner nicht erreichbar: gespeichert wird in „Videos\Clips“ statt gar nicht.
- Handy-App: startet auch, wenn beim Start noch kein Netz da ist; zwei PCs mit demselben Code verbinden sich nicht mehr jede Sekunde neu; lange Downloads brechen nicht mehr ab.
- Ein Update, das nicht starten darf (Rückfrage von Windows abgelehnt), beendet ClipTool nicht mehr. Updates schalten „Mit Windows starten“ nicht mehr wieder ein.

## Neu in 2.15.1

- **Gesperrte Aufnahme** (`display::capture_blocked`): VALORANT schließt sein Fenster manchmal mitten im Spiel von jeder Aufnahme aus (`WDA_EXCLUDEFROMCAPTURE`, Anti-Cheat), bis man es neu startet. Windows liefert dann kein Bild mehr. ClipTool umgeht das nicht, sagt es aber sofort: im Spiel, mit Ton, als Windows-Hinweis und links in der App. Ein Clip, der nur Altes zeigen würde, wird nicht gespeichert.
- Der Windows-Hinweis „Clip gespeichert“ entfällt, wenn der Hinweis im Spiel an ist. Er war doppelt, und auf manchen PCs spielte Windows dabei trotz stummer Meldung einen Ton.
- Neuer Schalter **Windows-Hinweise** (`windows_notices`): alle Meldungen von Windows aus.

## Neu in 2.15

Zwei Fehler sind behoben, durch die Clips fehlten oder den falschen Moment zeigten:

- **AV1** (`av1.rs`): ffmpeg schreibt AV1 zwar in MPEG-TS, liest es dort aber nicht wieder („muxed as a private data stream“). Clips, Sessions und Sofort-Wiederholungen scheiterten. Jetzt holt ClipTool das Bild selbst aus dem Puffer und gibt es ffmpeg als IVF, mit seinen Zeitstempeln. Der Ton geht als kleiner eigener MPEG-TS mit.
- **Pausen** (`Pace` in `recorder.rs`): Zeichnet das Spielfenster nichts (Alt+Tab aus einem Vollbildspiel, minimiert), steht ffmpeg. Danach füllt es die Lücke mit Kopien des letzten Bilds. Nach langen Pausen bei hoher Bildrate lag die Aufnahme so minutenlang zurück. Bräuchte sie dafür mehr als 20 Sekunden, fängt sie jetzt neu an (der Puffer ist dann leer), sonst bleibt alles, wie es ist. Der wartende Ton füllt nicht mehr den Arbeitsspeicher: Nach 40 bis 60 Sekunden wird er durch gleich lange Stille ersetzt. Der Kill-Feed-Leser bekommt nur echte Bilder.
- War das Fenster beim Start der Aufnahme minimiert, startet sie neu, sobald es wieder da ist. Vorher brach sie ab oder blieb winzig.
- Starten, Stoppen und Neustarten kommen sich nicht mehr in die Quere, und ein Neustart wartet auf einen Clip, der gerade gespeichert wird.
- Der Riot Client gilt nicht mehr als Spiel.

Dazu:

- **Eigener Ton** (`sound.rs`) statt des Windows-Tons: drei helle Töne, sobald ein Clip gespeichert ist, zwei tiefe, wenn es nicht geklappt hat. Lautstärke und „Anhören“ in den Einstellungen. Die Töne werden berechnet, es gibt keine Dateien.
- **Live-Stream an einen eigenen Server** bis 4K, 240 FPS und 500 Mbit/s. Mehr als das Spiel und die Aufnahme haben, wird nicht gesendet. Für Twitch und YouTube bleiben die alten Grenzen.
- **Max. Bitrate** bis 400 Mbit/s (vorher 200). Startet ein Encoder damit nicht, versucht es ClipTool mit 200. SVT-AV1 (Prozessor) kann höchstens 100.

## Neu in 2.13

Sicherheit: eine Durchsicht der ganzen App und des Servers, alle gefundenen Lücken sind zu.

- **Präparierte Dateien** (`util::input`): ffmpeg geht nach dem Inhalt, nicht nach der Endung. Eine Abspielliste, die sich `.mp4` nennt, hätte schon beim Vorschaubild andere Dateien oder Netzwerkpfade geöffnet (Windows schickt dabei die Anmeldung mit). Jede Eingabe nennt jetzt ihre Formate.
- **Oberfläche**: strenge Content-Security-Policy. Befehle nehmen nur noch Dateien aus dem Clip-Ordner an, „öffnen“ gibt es nicht mehr, und welches ffmpeg läuft, entscheidet nicht die Seite.
- **CS2-Schnittstelle** (`events.rs`): nur noch mit dem Geheimnis aus der Datei, die das Spiel liest (`cs2-token.txt`), nie von Webseiten, mit Grenzen für Größe und Zeit. CS2 einmal neu starten.
- **Update** (`updater.rs`): Der geprüfte Installer ist bis zum Start gesperrt, niemand kann ihn austauschen.
- **Geheimnisse**: Stream-Schlüssel, Discord-Webhook und Verbindungscode stehen verschlüsselt in der `config.json` (DPAPI, nur für diesen Windows-Nutzer). Der Webhook steht nie in einer Fehlermeldung.
- **Twitch-Chat** läuft verschlüsselt, Zeilen und Hinweise haben Grenzen.
- **Handy-App**: Push-Nachrichten gehen nur an die Dienste der Browser (ein Backslash in der Adresse umging die Prüfung), Anfragen haben Grenzen für Größe und Zeit, höchstens 8 offene Arbeiten, ein neuer Link beendet auch alte Benachrichtigungen. Über den ClipTool-Server sind Löschen, Umbenennen, Aufnehmen, Live und Screenshots gesperrt, bis man „Unterwegs fernsteuern“ einschaltet. Löschen vom Handy geht nur in den Papierkorb.
- **Server** (`relay/main.py`): Einer allein kann Plätze, Speicher, Prozessor und Tagesvolumen nicht mehr aufbrauchen; Fremde weist er ohne den PC ab (siehe `relay/README.md`).
- **Veröffentlichen**: Der Workflow baut ohne Schreibrechte und veröffentlicht in einem eigenen Schritt, fremde Actions sind auf einen Commit festgelegt. `release.ps1` nimmt nur die Versionsdateien in den Commit.
- Aktualisiert: p256 0.14 (crypto-bigint 0.7), hkdf 0.13, aes-gcm 0.11, sha2 0.11.
- Testschalter über Umgebungsvariablen (DevTools, andere Server) gibt es nur noch in Testversionen (`--features dev`).
- Nebenbei: Lag im Ordner ein Clip ohne Spielnamen, zeigte ClipTool beim Start nur „Sonstige“.

## Neu in 2.12

**„Unterwegs“ für alle** (`tunnel.rs`, `relay/main.py`): Ein Schalter in den Einstellungen, ohne eigenen Server, Konto oder Code. Die Handy-App geht dann auch außerhalb vom WLAN, solange der PC an ist. Jeder PC ist streng für sich:

- Jeder PC macht sich beim ersten Einschalten einen eigenen geheimen Schlüssel (`relay-key.txt`, 256 Bit). Seine Adresse `/p/<id>/` ist ein Hash davon. Nur wer den Schlüssel hat, kann sich als dieser PC melden; der Link fürs Handy enthält dazu wie bisher das 128-Bit-Token, das nur der PC kennt und prüft.
- Alle PCs teilen sich die Web-Adresse des Servers. Damit ein böswilliger PC kein Programm auf ein Handy bringen und dort nach Links anderer PCs suchen kann, gibt der Server Seiten und Skripte nur weiter, wenn sie Byte für Byte von ClipTool sind (`relay/pages.txt`), und setzt alle Kopfzeilen selbst. Sonst gehen nur JSON, Bilder und MP4 durch.
- Grenzen schützen den Server: 50 PCs, 5 GB pro PC und Tag, 50 GB insgesamt (einstellbar). Wer einen eigenen Server hat, trägt wie bisher dessen Verbindungscode ein.
- Fällt die Verbindung kurz aus, wartet das Handy bis zu 5 Sekunden, statt „Dein PC ist aus“ zu zeigen. Abgebrochene Antworten enden sofort.

## Neu in 2.11.1

- Die Verbindung zum Weiterleitungs-Server hält jetzt durch. Vorher brach sie alle 21 Sekunden kurz ab, und das Handy meldete in der Lücke „Dein PC ist aus“: Unter Windows wirkt ein Lese-Timeout nicht, wenn es an einer Kopie des Sockets gesetzt wird.

## Neu in 2.11

Die Handy-App (`remote.rs`) kann mehr:

- **Kürzen und teilen**: Start und Ende im Video setzen, als Original oder im Hochformat (9:16, links/Mitte/rechts). Der PC macht daraus einen neuen Clip. „Teilen“ lädt die Datei aufs Handy und öffnet das Teilen-Menü (TikTok, Instagram, WhatsApp, „Video sichern“). Das Teilen-Menü braucht https, also den Unterwegs-Link.
- **Benachrichtigungen** (`push.rs`): Web Push direkt vom PC an den Push-Dienst des Handys (Apple, Google, Mozilla, Microsoft). Die Nachricht ist für das Handy verschlüsselt (RFC 8291, „aes128gcm“) und mit dem Schlüssel des PCs signiert (VAPID, RFC 8292). Wählbar: bei jedem Clip oder nur bei Highlights. Ein Tipp auf die Nachricht öffnet den Clip. Auf dem iPhone geht das ab iOS 16.4, als App vom Home-Bildschirm und über den Unterwegs-Link.
- **Löschen** (in den Papierkorb am PC) und **Umbenennen**: Spiel und Zeit bleiben vorn im Namen, so behält der Clip seinen Platz in der Liste.
- **Rückblick und Montage vom Handy**: Rückblick der letzten Session; Montage aus den Favoriten, im Takt der eingestellten Musik.
- **Handy-Qualität** (`mobile.rs`): Unterwegs schickt ClipTool eine 720p-Fassung (H.264, etwa 3 Mbit/s; Grafikkarte, sonst Prozessor). Sie wird einmal gemacht und aufgehoben, die neuesten bis 2 GB. Sie spielt auch AV1-Clips auf älteren Handys ab. Im WLAN läuft das Original; einstellbar unter Einstellungen.
- Längere Arbeiten laufen am PC im Hintergrund, das Handy fragt nach dem Stand. Doppelte Aufträge laufen nur einmal, Handy-Fassungen haben eine eigene Warteschlange.
- Der Handy-Server beendet Verbindungen jetzt sauber. Vorher konnte Windows die Verbindung zurücksetzen, und das Ende einer Antwort ging verloren.

## Neu in 2.10

- **ClipTool aufs Handy** (`remote.rs`): Die Handy-Seite hat jetzt eine Galerie: Clips und Screenshots mit Vorschaubild, nach Spiel und Favoriten gefiltert, Player mit Vor- und Zurückspulen, Laden aufs Handy und Favorit setzen. Auf dem iPhone in Safari „Zum Home-Bildschirm“: ClipTool wird eine App mit eigenem Symbol.
- **Unterwegs** (`tunnel.rs`, `relay/`): Über einen kleinen eigenen Server (z. B. auf Bot-Hosting.net) geht die Handy-App auch außerhalb vom WLAN. ClipTool hält die Verbindung selbst (WebSocket, kein offener Port am Router), die Clips bleiben auf dem PC. Einrichtung in `relay/README.md`.

## Neu in 2.9

- **Stream-Overlays** (`chat.rs`): Twitch-Chat, Hinweise (neue Abos, verschenkte Abos, Raids, Bits) und ein eigener Text im Stream. Der Chat wird anonym über Twitchs IRC gelesen; ffmpegs `drawtext` liest kleine Textdateien mit `reload=1` für jedes Bild neu, ffmpeg läuft dafür im Overlay-Ordner. Clips bleiben ohne Overlays.
- **Leistungsdaten** (`perf.rs`, `perflog.rs`): FPS und Frametimes (Desktop Duplication: nur Bildwechsel gezählt, nie Bildinhalt gelesen), CPU, GPU, VRAM (PDH) und GPU-Temperatur (NVML) alle 500 ms; zu jedem Clip als Kurve im Player.
- **Clutch-Erkennung** in VALORANT (`valorant.rs`): Teamfarbe jeder Killfeed-Zeile, Tote pro Team und Runde (nur in Spike-Modi, Modus aus `ShooterGame.log`); allein gegen N und alle N fallen: „Clutch 1vN“. Im Zweifel kein Label.
- **Session-Rückblick** (`recap.rs`): Nach jedem Spiel die besten Momente (um Marker, sonst lauteste Stelle, sonst Clip-Ende) als bis zu 60 s langes Video in 9:16.
- **Montage im Takt** (`beats.rs`, `exports.rs`): Beat- und Takterkennung (Onset-Hüllkurve, Autokorrelation, dynamische Programmierung); Übergänge auf Takten, Zoom-Pulse auf starken Schlägen.
- **Speicher sparen** (`archive.rs`): Clips nach N Tagen in AV1 (Grafikkarte; sonst HEVC oder SVT-AV1), nur ohne laufendes Spiel. Ersetzt wird erst nach Prüfung (Länge, Tonspuren); Name und Datum bleiben. An echten Clips etwa 75 % kleiner bei SSIM 0,995.
- **Handy als Fernbedienung** (`remote.rs`): Webseite im Heimnetz mit festem Link (128-Bit-Token, QR-Code), als App auf den Startbildschirm: Clip, langer Clip, Marker, Screenshot, Replay, Aufnahme, Session, Live.
- VALORANT: Die letzte Runde eines Matches (im Log „Match Ended“) beendet die Kill-Serie sofort.

## Neu in 2.8

- **Puffer im Arbeitsspeicher** (`buffer.rs`): ffmpeg schreibt einen MPEG-TS-Strom nach stdout. ClipTool schneidet ihn an jedem Video-Keyframe (alle 2 s) in Stücke und hält die neuesten im RAM; ein Clip kopiert sie nur in eine MP4. „Automatisch“ nimmt den RAM, wenn der Puffer höchstens 2 GB und ein Sechstel des Arbeitsspeichers braucht, sonst wie bisher Dateien auf der SSD.
- **HDR** (`display.rs`, `recorder.rs`): Ist der Monitor im HDR-Modus (DXGI-Farbraum G2084), kommt das Bild mit 10 Bit und wird auf der Grafikkarte per `libplacebo` (BT.2390) in normales Video umgerechnet. Geht das nicht (kein Vulkan), startet die Aufnahme ohne Umrechnung.
- **Leistungsprofile**: Leistung, Ausgewogen, Qualität (NVENC p2/p5/p7, AMF speed/balanced/quality, Quick Sync und x264 entsprechend).
- **Ton pro App** (`proc_audio.rs`, `audio.rs`): Mit „Spiel und ausgewählte Apps“ nimmt ClipTool per WASAPI-Process-Loopback nur das Spiel (mit allen Unterprozessen) und die Apps aus „Apps im Clip“ (`sound_apps`, anfangs Discord, TeamSpeak, Mumble, Guilded) auf; alle anderen Programme und Systemtöne bleiben draußen. Die Einstellungen bieten bekannte Apps und alle an, die gerade Ton geöffnet haben (`playing_apps`, Audio-Sessions). Eine geänderte Auswahl gilt nach wenigen Sekunden, ohne Neustart der Aufnahme. Mit getrennten Spuren hat ein Clip vier Tonspuren: Mix, Spiel, Mikrofon, Apps. Der Mixer (Einstellungen → Audio) zeigt Spiel, Mikrofon und jede App als Leiste mit Regler (0- bis 2-fach, `sound_volumes` je Exe), Stereo-Pegel und Stumm-Knopf. Lautstärken gelten sofort, ohne Neustart (`audio::set_mix`, neue Werte werden über einen Block eingeblendet). Die Pegel (`audio_levels`) kommen während der Aufnahme aus dem Mixer, sonst aus den Audio-Sessions von Windows; das Mikrofon nur während der Aufnahme.
- **Rauschfilter** fürs Mikrofon: RNNoise (`nnnoiseless`), „Stark“ schaltet zusätzlich Pausen stumm.
- **Sessions**: Nimmt die ganze Session auf (Knopf, Hotkey oder automatisch pro Spiel). Die fertigen Puffer-Stücke werden laufend in eine Datei geschrieben und am Ende ohne Neu-Kodierung zu `…_Session.mp4`; Marker kommen mit.
- **Live-Stream** zu Twitch, YouTube oder einem eigenen RTMP-Server: ein zweiter Encoder (eigene Auflösung, Bildrate, Bitrate) über ffmpegs `tee`-Muxer. Bricht die Verbindung ab, läuft die Aufnahme weiter und die Seitenleiste zeigt den Fehler. Der Stream-Schlüssel steht in keinem Log.
- **Editor**: Tempo 0,25× bis 4× (schneller behält die Tonhöhe, `atempo`), weiche Rampen, Rückwärts (bis 10 s), Sticker (Emojis oder eigene Bilder, im Player verschiebbar) und Sound-Effekte (Hitmarker, Airhorn, Boom, Whoosh, Ding – von ffmpeg erzeugt – oder eigene Sounds).
- **Teilen-Link** (`upload.rs`): Lädt den Clip (oder den Zuschnitt) zu Litterbox (72 Stunden) oder Catbox hoch und kopiert den Link. Zu große Clips werden vorher verkleinert. Beim ersten Mal fragt ClipTool nach.
- **Sofort-Replay** (`replay.rs`, `ui/replay.html`): Hotkey (Standard Alt + F12) spielt die letzten Sekunden in einem kleinen Fenster unten rechts über dem Spiel; das Fenster nimmt keinen Fokus und lässt Klicks durch.
- Tests ohne Bildschirm und Mikrofon: `CLIPTOOL_TEST_SOURCE=1` (oder `hdr`) und `CLIPTOOL_TEST_AUDIO=1` ersetzen Bild und Ton durch Testsignale, `CLIPTOOL_UPLOAD_URL` lenkt Uploads auf einen lokalen Server. Alle diese Schalter wirken nur in Testversionen (`cargo build --features dev`, Debug-Builds und `cargo test`).

## Neu in 2.7

- **Marker** (`recorder.rs`): Der Hotkey (Standard Alt + F5) merkt sich das Puffer-Segment und die Sekunde darin. Beim Speichern landen die Marker, die in den Clip fallen, in `library.json`; der Player zeigt sie als gelbe Rauten, **M** / **Umschalt + M** springen hin.
- **Highlights** (`highlights.rs`): Pegel in 0,1-s-Schritten; laut ist, was 12 dB über dem Median des Clips liegt (mindestens -32 dBFS). Gruppen werden mit 3 s Vorlauf und 2 s Nachlauf zu 5–20 s langen Vorschlägen.
- **Wasserzeichen** (`watermark.rs`): Text (`drawtext`) oder Bild (`movie` + `overlay`) in einer Ecke, auf allen Exporten; die Dateien liegen im Arbeitsordner des ffmpeg-Laufs, damit kein Pfad escaped werden muss.
- **Montagen** (`exports.rs`): Übergänge per `xfade` (fade, fadewhite, zoomin, slideleft, circleopen, abwechselnd oder harter Schnitt). Musik wird per `loudnorm` auf einen festen Pegel gebracht, geloopt, ein- und ausgeblendet und per `sidechaincompress` unter lauten Spielmomenten leiser.
- **Statistik** (`stats.rs`): Clips pro Woche (8 Wochen), Kills pro Spiel aus den Dateinamen, Speicher, bester Clip des Monats (Best-of-Punkte).
- **Ton getrennt** (`edits.rs`): Bei Clips mit getrennten Spuren mischt der Editor Spur 2 (Spiel) und 3 (Mikrofon) mit eigenen Pegeln neu.
- **Automatische Untertitel** (`subtitles.rs`): ffmpegs `whisper`-Filter (whisper.cpp) mit dem Modell `ggml-base.bin` (148 MB, SHA-256 geprüft, liegt in `%LOCALAPPDATA%\ClipTool\models`). Bei getrennten Spuren wird die Mikrofon-Spur erkannt.
- **Microsoft Store** (`msix.ps1`, `packaging/msix`): MSIX-Paket, das der Store selbst signiert. Die Store-Version aktualisiert sich nicht selbst, Autostart läuft über eine Startup-Task. Anleitung: [packaging/msix/STORE.md](packaging/msix/STORE.md).
- **Download-Seite** zweisprachig (Deutsch/Englisch nach Browser-Sprache) mit Screenshots in `docs/screenshots`.
## Neu in 2.6

- **Neues Design** (`ui/style.css`): Der Inhalt liegt als abgerundete Fläche neben der Seitenleiste.
  - Aufnahme-Karte mit pulsierendem Punkt, solange der Puffer läuft.
  - Clip-Karten mit Hover-Effekt und Play-Symbol.
  - Auswahl-Leiste, Menüs und Hinweise schweben mit Glas-Effekt über dem Inhalt.
  - Player mit runder Play-Taste, Werkzeuggruppe und neuer Zeitleiste.
  - Einstellungen als Karten.
  - Alle vier Farbschemas (Dunkel, Hell, OLED, Nord) sind angepasst.
  - Im kleinen Fenster rutscht die Werkzeugleiste unter den Titel.
- Behoben: Das Rechtsklick-Menü war manchmal fast so breit wie das Fenster.

## Neu in 2.5

- **Bearbeiten im Player** (`edits.rs`): Zeitlupe (0,5× oder 0,25×, der Ton wird tiefer), Zoom (1,5×, 2×, 3×, weich ein- und ausgeblendet) und Text (oben, Mitte, unten; drei Größen; mehrere Zeilen). Untertitel lassen sich aus einer `.srt`-Datei laden. Der Player zeigt alles live; „Mit Effekten speichern“ rendert einen neuen Clip `…_bearbeitet.mp4` in einem ffmpeg-Lauf: Der Clip wird an den Effekt-Grenzen in Abschnitte geteilt (jeder Abschnitt ist ein eigener Eingang mit `-ss`/`-t`, also nichts im Speicher gepuffert), Zoom per `zoompan`, Zeitlupe per `setpts`/`asetrate`, danach `concat` und `drawtext` (Text aus Dateien im Arbeitsordner, daher kein Escaping von Pfaden oder Text nötig).
- **Best-of der Woche** (`bestof.rs`): Jeden Montag (sobald kein Spiel läuft) eine Montage der Vorwoche aus Favoriten und Auto-Clips, nach Punkten sortiert (Favorit, Ace, 4K …), höchstens 12 Clips und 4 Minuten, in Aufnahme-Reihenfolge. Erledigte Wochen stehen in `bestof.json`. „Jetzt erstellen“ in den Einstellungen nimmt die letzten 7 Tage.
- **Aufs Handy** (`phone.rs`): Kleiner Webserver im Heimnetz, nur für die gewählten Dateien, mit zufälliger Adresse (128 Bit) als QR-Code. Unterstützt Range-Anfragen (nötig, damit Handys Videos im Browser abspielen). Endet, wenn der Dialog geschlossen wird, spätestens nach 15 Minuten ohne Anfrage. Windows fragt beim ersten Mal nach der Firewall.
- **Hochladen** zu YouTube, YouTube Shorts und TikTok: ClipTool bereitet die Datei vor (Shorts/TikTok: 9:16, H.264), kopiert Datei und Pfad und öffnet die Upload-Seite; dort „Dateien auswählen“, Strg+V, Enter. Ein direkter Upload über die Schnittstellen von Google und TikTok ginge nur mit einer von Google bzw. TikTok geprüften Entwickler-App; ungeprüfte Apps dürfen dort nur private Videos hochladen.
- **winget** (`winget.ps1`): Manifest für `winget install Lolfa0506.ClipTool` (siehe unten). Der Installer kennt dafür `/CURRENTUSER` und `/ALLUSERS`.
- **Release über GitHub Actions** (`.github/workflows/release.yml`): Eine neue Version lässt sich ohne den eigenen PC veröffentlichen.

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

Das FFmpeg von winget dient nur Tests und Entwicklung. Installer und Store-Paket bekommen das FFmpeg aus `rust\ffmpeg.ps1` (8.1.1, geprüft per SHA-256; dort steht auch, warum diese Version).

## Neue Version veröffentlichen (Update für alle)

```powershell
.\rust\release.ps1 -Version 2.3.0 -Notes "Was neu ist", "Was behoben ist"
```

Das Skript erhöht die Versionsnummer, baut App und Installer, committet, setzt den Tag, pusht und legt das GitHub-Release an (Installer + ZIP). GitHub veröffentlicht für jede Datei eine SHA-256-Prüfsumme. `-BuildOnly` baut nur, ohne etwas zu veröffentlichen.

### Ohne eigenen PC (GitHub Actions)

Auf github.com oder in der GitHub-App: **Actions → Release → Run workflow**, Version eintragen (z. B. `2.5.1`), unter „Was neu ist“ die Punkte mit `|` trennen, starten. Ein Windows-Server von GitHub lädt das FFmpeg-Build, das ClipTool mitliefert (geprüft per SHA-256), baut App und Installer mit `release.ps1` und veröffentlicht das Release. Dauert etwa 15–20 Minuten. Mit ausgeschaltetem „Veröffentlichen“ wird nur gebaut; Installer und ZIP liegen dann 7 Tage als Download am Workflow-Lauf.

Vom PC aus geht dasselbe mit `.\rust\release.ps1 -Version 2.5.1 -Notes "…" -Cloud` (vorher committen und pushen; danach `git pull`, weil der Server die neue Versionsnummer committet).

### winget

Nach einem Release:

```powershell
.\rust\winget.ps1 -Version 2.5.0
```

Das schreibt das Manifest nach `rust\winget\manifests\l\Lolfa0506\ClipTool\<Version>\` und prüft es mit `winget validate`. Damit `winget install Lolfa0506.ClipTool` bei allen funktioniert, kommt der Ordner per Pull Request nach [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) (gleicher Pfad unter `manifests/`). Beim ersten Pull Request bittet ein Bot, die Contributor License Agreement von Microsoft zu bestätigen. Nach der Prüfung durch Microsoft (meist wenige Tage) ist das Paket verfügbar. winget lädt und startet den Installer selbst, die Warnung „Der Computer wurde durch Windows geschützt“ aus dem Browser-Download erscheint dabei in der Regel nicht.

Installierte ClipTools (ab 2.2.0) sehen das Release beim nächsten Start bzw. innerhalb von 6 Stunden:

- `updater.rs` fragt `api.github.com/repos/Lolfa0506/ClipTool/releases/latest` ab und vergleicht die Version.
- Der Installer wird in einen neuen Ordner unter `%TEMP%\ClipTool-Update` geladen und nur gestartet, wenn seine SHA-256 zur Angabe von GitHub passt. Von der Prüfung bis zum Ende der Installation ist die Datei gesperrt.
- Installiert wird erst nach Bestätigung: Die App zeigt einen Dialog „Update auf Version X" mit den Neuerungen (Jetzt aktualisieren / Später). Nach „Später" bleibt der Hinweis unten links.
- Der Installer läuft still mit `/UPDATE=1`, ersetzt die App und startet sie mit `--updated` neu. Bei einer Installation unter `Program Files` fragt Windows einmal per UAC.

## Tests

Die Oberfläche lässt sich automatisch steuern: In einer Testversion (`--features dev`) öffnet WebView2 mit der Umgebungsvariable `CLIPTOOL_DEVTOOLS_PORT=9333` einen lokalen DevTools-Port. Sonst ist der Port zu.

Updater testen (auch nur mit `--features dev`): `CLIPTOOL_FAKE_VERSION=2.0.0` lässt die App sich für älter halten. `CLIPTOOL_UPDATE_DRYRUN=1` lädt und prüft das Update, startet den Installer aber nicht.
