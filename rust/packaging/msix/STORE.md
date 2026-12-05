# ClipTool im Microsoft Store

Im Store bekommt ClipTool keine Windows-Warnung beim Installieren: Microsoft signiert das Paket selbst. Für Einzelpersonen ist das Entwicklerkonto kostenlos.

## Was schon fertig ist

- **MSIX-Paket:** `rust\msix.ps1 -Version x.y.z` baut `rust\dist\ClipTool-x.y.z.msix` aus derselben App wie der Installer.
- **Store-Version der App:**
  - Sie aktualisiert sich nicht selbst, das übernimmt der Store.
  - „Mit Windows starten“ schaltest du in den Windows-Einstellungen unter Apps → Autostart ein. Dann startet ClipTool unsichtbar im Infobereich.
- **Datenschutz-Seite:** https://lolfa0506.github.io/ClipTool/privacy.html
- **Store-Texte:** stehen unten. **Screenshots:** als WebP in `docs/screenshots/`. Der Store nimmt nur PNG, also vorher umwandeln.

## Was du machen musst

Diese Schritte kann nur der Kontoinhaber erledigen: Konto anlegen, Identität bestätigen und den Bedingungen zustimmen.

1. **Konto anlegen.** https://storedeveloper.microsoft.com öffnen, **Einzelentwickler** wählen und mit deinem Microsoft-Konto anmelden. Microsoft prüft deine Identität mit Ausweis und Selfie.
2. **App anlegen.** Im Partner Center: **Apps und Spiele → Neues Produkt → MSIX- oder PWA-App**. Den Namen **ClipTool** reservieren. Ist er vergeben, nimm einen eigenen Namen ohne Beschreibung darin, zum Beispiel „Lolfa ClipTool“ (Store-Regel 10.1.1: kein beschreibender Text im Namen). Dann muss auch `DisplayName` in `AppxManifest.xml` so heißen.
3. **Identität eintragen.** Unter **Produktverwaltung → Produktidentität** stehen drei Werte:
   - `Package/Identity/Name`
   - `Package/Identity/Publisher`
   - `Package/Properties/PublisherDisplayName`

   Kopiere `store.example.json` zu `store.json` (im selben Ordner) und trag die drei Werte dort ein.
4. **Paket bauen.**

   ```powershell
   .\rust\build.ps1
   .\rust\msix.ps1 -Version 2.13.0
   ```

5. **Einreichung ausfüllen:**
   - **Preise und Verfügbarkeit:** kostenlos, alle Märkte. Beim ersten Mal die Sichtbarkeit auf eine **private Zielgruppe** (nur dein Konto) stellen, wenn Partner Center das anbietet: So testest du die Store-Version, bevor andere sie sehen.
   - **Eigenschaften:** Kategorie „Foto & Video“.
   - **Datenschutz-URL:** siehe oben.
   - **Altersfreigaben:** Fragebogen ehrlich ausfüllen. ClipTool bringt keine eigenen Inhalte mit und hat keinen eigenen Chat. Es kann aber Clips ins Internet hochladen (Teilen-Link, Discord), live streamen und dabei den Twitch-Chat anzeigen. Wird danach gefragt, ist die Antwort Ja.
   - **Pakete:** `ClipTool-x.y.z.msix` hochladen.
   - **Funktionen mit Begründung:** Bei `runFullTrust` den Text aus „Begründung für runFullTrust“ unten einfügen.
   - **Store-Eintrag (Deutsch und Englisch):** Texte von unten einfügen, PNG-Screenshots hochladen.
6. **Absenden.** Die Prüfung dauert meist ein bis drei Tage.
7. **Testen und freigeben.** Die Store-Version installieren und prüfen: Aufnahme (ohne gelben Rand um das Spiel, sobald Windows es ClipTool erlaubt hat), Ton vom Mikrofon, Auto-Clips, Handy-App. Erst dann die Sichtbarkeit auf öffentlich stellen.

Für ein Update der Store-Version: Version erhöhen, neues MSIX bauen und in einer neuen Einreichung hochladen.

## Store-Texte

### Deutsch

**Kurzbeschreibung:** Nimmt im Hintergrund auf, während du spielst – ein Hotkey speichert die letzten Sekunden als Clip.

**Beschreibung:**

ClipTool erkennt deine Spiele und nimmt im Hintergrund auf, auf der Grafikkarte (NVIDIA, AMD oder Intel) und mit kaum FPS-Verlust. Drück Alt + F8 und die letzten 30 Sekunden liegen als Video bereit.

• In VALORANT, CS2 und League of Legends clippt ClipTool deine 3Ks, 4Ks und Aces von selbst
• Marker-Hotkey: Stellen während des Spielens markieren und im Player direkt hinspringen
• Highlights: ClipTool findet laute Momente und schlägt sie als Clip vor – in jedem Spiel
• Sofort-Replay über dem Spiel und ganze Sessions aufnehmen
• Mixer wie am Mischpult, mit Fadern und Pegelanzeige: Du bestimmst, welche Apps im Clip zu hören sind und wie laut – neben dem Spiel etwa Discord, Spotify oder der Browser, jede Quelle auf Wunsch als eigene Tonspur
• Eigenes Design: fünf Farbschemas, eigene Akzentfarbe und ein eigenes Hintergrundbild, zum Beispiel ein Screenshot aus deinem Lieblingsspiel
• Zuschneiden, Zeitlupe, Zoom, Text und automatische Untertitel (Spracherkennung auf deinem PC)
• Export für Discord (unter 10 MB), TikTok und YouTube Shorts (9:16), GIF – auf Wunsch mit Wasserzeichen
• Montagen mit Übergängen und Musik, Rückblick nach jedem Spiel, jeden Montag ein Best-of der Woche
• Statistik und Leistungsdaten: Clips pro Woche, FPS, CPU und GPU zu jedem Clip
• Live-Stream zu Twitch oder YouTube, während die Clips weiterlaufen
• Handy-App: Clips ansehen und ClipTool fernsteuern, im WLAN oder auf Wunsch von unterwegs

Kein Konto, keine Werbung, keine Nutzungsstatistik. Deine Clips liegen auf deinem PC. Ins Internet geht nur, was du selbst einschaltest oder teilst: Teilen-Link, Discord, Live-Stream und der Zugriff von unterwegs. Der läuft über den ClipTool-Server (er speichert nichts davon, Näheres in der Datenschutzerklärung) oder über deinen eigenen Server. ClipTool ist kostenlos, der Quellcode liegt auf GitHub.

### English

**Short description:** Records in the background while you play – a hotkey saves the last seconds as a clip.

**Description:**

ClipTool detects your games and records in the background, on the graphics card (NVIDIA, AMD or Intel) with hardly any FPS loss. Press Alt + F8 and the last 30 seconds are ready as a video.

• In VALORANT, CS2 and League of Legends ClipTool clips your 3Ks, 4Ks and aces by itself
• Marker hotkey: mark moments while you play and jump straight to them in the player
• Highlights: ClipTool finds loud moments and suggests them as clips – in every game
• Instant replay over the game and whole-session recording
• A mixer like a mixing desk, with faders and level meters: you choose which apps are heard in the clip and how loud – besides the game, Discord, Spotify or your browser, say – each source on its own track if you like
• Your own look: five themes, your own accent color and a background picture of your own, a screenshot of your favourite game, say
• Trim, slow motion, zoom, text and automatic subtitles (speech recognition on your PC)
• Export for Discord (below 10 MB), TikTok and YouTube Shorts (9:16), GIF – with a watermark if you like
• Montages with transitions and music, a recap after every game, a best-of of the week every Monday
• Statistics and performance data: clips per week, FPS, CPU and GPU for every clip
• Live streaming to Twitch or YouTube while clips keep working
• Phone app: watch your clips and control ClipTool, on Wi-Fi or, if you turn it on, on the go

No account, no advertising, no usage tracking. Your clips are stored on your PC. Only what you turn on or share yourself goes to the internet: share links, Discord, live streams and access on the go. That one runs through ClipTool's server (it stores none of it, see the privacy policy) or through a server of your own. ClipTool is free and its source code is on GitHub.

## Begründung für runFullTrust

Das Feld steht unter **Übermittlungsoptionen**, erst nach dem Hochladen des Pakets, und nimmt höchstens 500 Zeichen:

Win32 desktop game recorder with bundled FFmpeg. Needs full trust to capture the screen (Desktop Duplication, Windows Graphics Capture) and game, voice chat and microphone sound (WASAPI), use global hotkeys while a game has focus, detect games and read their local kill events (CS2 Game State Integration file, League live data), and run a local web server for the optional phone app. Recordings stay on the PC unless the user shares or streams them or turns on phone access on the go.
