# ClipTool-Weiterleitung („Unterwegs“)

Kleiner Server, über den die Handy-App von ClipTool auch außerhalb vom WLAN geht – solange der PC an ist und ClipTool läuft.

- ClipTool baut die Verbindung zum Server selbst auf (WebSocket). Am Router muss nichts freigegeben werden.
- Die Clips bleiben auf dem PC. Der Server speichert nichts, er reicht nur Anfragen und Antworten durch.
- Ist der PC aus, zeigt die Seite „Dein PC ist aus“.
- Welche Clips ein Handy sieht, entscheidet der PC: Der Link enthält ein zufälliges 128-Bit-Token.

Zwei Arten von PCs:

| | Besitzer | Gäste |
|---|---|---|
| wer | wer den Schlüssel des Servers kennt (ein PC) | jeder mit ClipTool und eingeschaltetem „Unterwegs“ |
| Adresse | `https://server/<Token>/` | `https://server/p/<id>/<Token>/` |
| Schlüssel | `agent_key.txt` auf dem Server | macht jeder PC selbst, bleibt auf dem PC; die id ist ein Hash davon |
| Grenzen | kein Tagesvolumen, immer ein Platz frei | Anzahl, GB pro Tag, offene Anfragen |
| Löschen, Umbenennen, Aufnehmen, Live, Screenshot vom Handy | immer | nur, wenn am PC „Unterwegs fernsteuern“ an ist |

Ein Gast kann sich nicht als anderer PC melden, keine Anfragen anderer sehen oder beantworten und sieht nur, was an seine Adresse geht. Weil alle dieselbe Web-Adresse teilen, gibt der Server nur JSON, Bilder und MP4 weiter; Seiten und Skripte nur, wenn ihr Hash in `pages.txt` steht (die echten von ClipTool), mit eigenen Kopfzeilen und eigener Nonce. Das gilt auch für den PC des Besitzers, damit ein gestohlener Schlüssel den anderen nicht schadet. Die Liste holt er sich aus diesem Repository.

Der PC nennt beim Verbinden den SHA-256 des Tokens aus seinen Links (`X-Token-Hash`, ab 2.13). Anfragen ohne richtiges Token weist der Server damit selbst ab: Sie kosten keinen Platz und den PC nichts.

Was der Betreiber des Servers (und der Hoster) könnte: Er sieht beim Durchleiten Links und Inhalte. Wer das nicht möchte, nimmt einen eigenen Server oder bleibt im WLAN.

## Einrichten (z. B. Bot-Hosting.net)

1. Neues Deployment: Anwendung, Quelle „Leer“, Laufzeit Python. 256 MB RAM reichen.
2. `main.py`, `requirements.txt` und `pages.txt` aus diesem Ordner hochladen. Startdatei ist `main.py`.
   (`pages.txt` sind die Seiten, die der Server kennt. Neuere holt er sich selbst von GitHub. Ohne die Datei und ohne GitHub zeigt er „Bitte ClipTool aktualisieren“; ClipTool bis 2.11 kennt er nicht.)
3. Unter „Domains“ die HTTPS-Adresse aktivieren, dann starten.
4. In der Konsole steht beim ersten Start der Verbindungscode: `https://<Adresse dieses Servers>#<Schlüssel>`.
   Als Adresse die aus Schritt 3 einsetzen. Später zeigt ihn die Konsole nur mit der Umgebungsvariable `SHOW_CODE=1`.
5. Diesen Code in ClipTool unter Einstellungen → ClipTool aufs Handy → „Eigener Server“ einfügen.
   Der QR-Code („QR-Code zeigen“) führt dann über den Server und geht überall.

Der Schlüssel liegt in `agent_key.txt` neben `main.py`. Gesetzt wird er beim ersten Start, oder vorher über die Umgebungsvariable `AGENT_KEY` (mindestens 32 Zeichen). Wer ihn ändert oder löscht, braucht in ClipTool den neuen Code.

Der Port kommt aus `SERVER_PORT` oder `PORT` (sonst 8080).

Grenzen für Gäste (Umgebungsvariablen): `GUESTS` (PCs gleichzeitig, sonst 50; `0` = keine Gäste), `GUEST_GB` (GB pro Tag und PC, sonst 5), `GUESTS_GB` (GB pro Tag für alle zusammen, sonst 50).

## Ablauf

| Weg | Zweck |
|---|---|
| `GET /agent/control` (WebSocket, `Authorization: Bearer <Schlüssel>`) | Leitung zum PC: pro Anfrage eine JSON-Nachricht `{"id", "method", "path", "range"}` |
| `GET /agent/data/<id>` (WebSocket, gleicher Schlüssel) | Antwort des PC: erst `{"status", "headers"}`, dann der Inhalt in Stücken |
| `GET /pc/control`, `GET /pc/data/<id>` | dasselbe für Gäste, `Bearer` ist der eigene Schlüssel des PCs |
| `GET /health` | `{"pc": true/false}` (PC des Besitzers) |
| `/p/<id>/…` | wird an den Gast mit dieser id weitergereicht |
| alles andere | wird an den PC des Besitzers weitergereicht (GET, HEAD, POST) |

Der Server gibt Stücke nur so schnell weiter, wie das Handy sie abnimmt (Warteschlange mit 2 Plätzen). Videos laufen deshalb ohne Zwischenspeicher.

Damit einer allein die anderen nicht ausbremsen kann:

- 96 offene Anfragen, davon Gäste zusammen 64. Die Gäste einer Adresse haben 16 Plätze, wird es eng 4; ein Handy wartet bis zu 4 Sekunden auf einen Platz.
- Ein Besucher: 16 offene Anfragen je PC, 48 insgesamt, 600 pro Minute (gilt auch beim Besitzer).
- Gäste: 5 PCs je Adresse, `GUEST_GB` pro Tag und PC, das Doppelte pro Adresse, `GUESTS_GB` für alle.
- Nachrichten ohne Kompression und höchstens 128 KB. Steht eine Antwort 60 Sekunden still, endet sie; solange sie vorankommt, darf sie Stunden dauern. Ein angehaltenes Video holt sich den Rest von selbst neu.
- Wer Nachrichten schickt, die ClipTool nie schickt, wird getrennt.
