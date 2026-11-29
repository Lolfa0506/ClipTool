# ClipTool im Microsoft Store

Im Store bekommt ClipTool keine Windows-Warnung beim Installieren: Microsoft signiert das Paket selbst. Für Einzelpersonen ist das Entwicklerkonto kostenlos.

## Was schon fertig ist

- **MSIX-Paket:** `rust\msix.ps1 -Version x.y.z` baut `rust\dist\ClipTool-x.y.z.msix` aus derselben App wie der Installer.
- **Store-Version der App:**
  - Sie aktualisiert sich nicht selbst, das übernimmt der Store.
  - „Mit Windows starten“ schaltest du in den Windows-Einstellungen unter Apps → Autostart ein. Dann startet ClipTool unsichtbar im Infobereich.
- **Datenschutz-Seite:** https://lolfa0506.github.io/ClipTool/privacy.html
- **Store-Texte und Screenshots:** stehen unten bzw. liegen in `docs/screenshots/`.

## Was du machen musst

Diese Schritte kann nur der Kontoinhaber erledigen: Konto anlegen, Identität bestätigen und den Bedingungen zustimmen.

1. **Konto anlegen.** https://storedeveloper.microsoft.com öffnen, „Get started“ / „Loslegen“ klicken und **Einzelperson** wählen. Dann mit deinem Microsoft-Konto anmelden. Microsoft prüft deine Identität mit Ausweis und Selfie.
2. **App anlegen.** Im Partner Center: **Apps und Spiele → Neues Produkt → MSIX- oder PWA-App**. Den Namen **ClipTool** reservieren. Ist er vergeben, nimm zum Beispiel „ClipTool – Game Clips“.
3. **Identität eintragen.** Unter **Produktverwaltung → Produktidentität** stehen drei Werte:
   - `Package/Identity/Name`
   - `Package/Identity/Publisher`
   - `Package/Properties/PublisherDisplayName`

   Kopiere `store.example.json` zu `store.json` (im selben Ordner) und trag die drei Werte dort ein.
4. **Paket bauen.**

   ```powershell
   .\rust\build.ps1
   .\rust\msix.ps1 -Version 2.7.0
   ```

5. **Einreichung ausfüllen:**
   - **Preise und Verfügbarkeit:** kostenlos, alle Märkte.
   - **Eigenschaften:** Kategorie „Foto & Video“.
   - **Datenschutz-URL:** siehe oben.
   - **Altersfreigaben:** Fragebogen ausfüllen. ClipTool hat keine eigenen Inhalte und keinen Chat, das ergibt die niedrigste Stufe.
   - **Pakete:** `ClipTool-x.y.z.msix` hochladen.
   - **Funktionen mit Begründung:** Bei `runFullTrust` den Text aus „Begründung für runFullTrust“ unten einfügen.
   - **Store-Eintrag (Deutsch und Englisch):** Texte von unten einfügen, Screenshots aus `docs/screenshots/de` bzw. `docs/screenshots/en` hochladen.
6. **Absenden.** Die Prüfung dauert meist ein bis drei Tage.

Für ein Update der Store-Version: Version erhöhen, neues MSIX bauen und in einer neuen Einreichung hochladen.

## Store-Texte

### Deutsch

**Kurzbeschreibung:** Nimmt im Hintergrund auf, während du spielst – ein Hotkey speichert die letzten Sekunden als Clip.

**Beschreibung:**

ClipTool erkennt deine Spiele und nimmt im Hintergrund auf, auf der Grafikkarte (NVIDIA, AMD oder Intel) und mit kaum FPS-Verlust. Drück Alt + F8 und die letzten 30 Sekunden liegen als Video bereit.

• In VALORANT, CS2 und League of Legends clippt ClipTool deine 3Ks, 4Ks und Aces von selbst
• Marker-Hotkey: Stellen während des Spielens markieren und im Player direkt hinspringen
• Highlights: ClipTool findet laute Momente und schlägt sie als Clip vor – in jedem Spiel
• Zuschneiden, Zeitlupe, Zoom, Text und automatische Untertitel (Spracherkennung auf deinem PC)
• Spiel und Stimme getrennt lauter oder leiser
• Export für Discord (unter 10 MB), TikTok und YouTube Shorts (9:16), GIF – auf Wunsch mit Wasserzeichen
• Montagen mit Übergängen und Musik, jeden Montag ein Best-of der Woche
• Statistik: Clips pro Woche, Aces und 4Ks pro Spiel, bester Clip des Monats
• Clips per QR-Code aufs Handy, ohne Cloud und ohne Konto

Alles bleibt auf deinem PC. ClipTool ist kostenlos, der Quellcode liegt auf GitHub.

### English

**Short description:** Records in the background while you play – a hotkey saves the last seconds as a clip.

**Description:**

ClipTool detects your games and records in the background, on the graphics card (NVIDIA, AMD or Intel) with hardly any FPS loss. Press Alt + F8 and the last 30 seconds are ready as a video.

• In VALORANT, CS2 and League of Legends ClipTool clips your 3Ks, 4Ks and aces by itself
• Marker hotkey: mark moments while you play and jump straight to them in the player
• Highlights: ClipTool finds loud moments and suggests them as clips – in every game
• Trim, slow motion, zoom, text and automatic subtitles (speech recognition on your PC)
• Make game sound and voice louder or quieter on their own
• Export for Discord (below 10 MB), TikTok and YouTube Shorts (9:16), GIF – with a watermark if you like
• Montages with transitions and music, a best-of of the week every Monday
• Statistics: clips per week, aces and 4Ks per game, best clip of the month
• Send clips to your phone with a QR code, no cloud and no account

Everything stays on your PC. ClipTool is free and its source code is on GitHub.

## Begründung für runFullTrust

ClipTool is a desktop game recorder (Win32). It needs full trust to:

- capture the screen through the Desktop Duplication API and Windows Graphics Capture (bundled FFmpeg);
- register global hotkeys, so clips can be saved while a game has the focus;
- detect running games;
- run a small local web server that sends clips to a phone in the home network.

All recordings stay on the user's PC.
