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
| Grenzen | keine | Anzahl, GB pro Tag, offene Anfragen |

Ein Gast kann sich nicht als anderer PC melden, keine Anfragen anderer sehen oder beantworten und sieht nur, was an seine Adresse geht. Weil alle dieselbe Web-Adresse teilen, gibt der Server von Gästen nur JSON, Bilder und MP4 weiter; Seiten und Skripte nur, wenn ihr Hash in `pages.txt` steht (die echten von ClipTool), mit eigenen Kopfzeilen und eigener Nonce. Die Liste holt er sich aus diesem Repository.

## Einrichten (z. B. Bot-Hosting.net)

1. Neues Deployment: Anwendung, Quelle „Leer“, Laufzeit Python. 256 MB RAM reichen.
2. `main.py` und `requirements.txt` aus diesem Ordner hochladen. Startdatei ist `main.py`.
3. Unter „Domains“ die HTTPS-Adresse aktivieren, dann starten.
4. Die Adresse einmal im Browser öffnen. In der Konsole steht danach:
   `Verbindungscode (ClipTool > Einstellungen > Handy-App > Eigener Server): https://…#…`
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

Der Server gibt Stücke nur so schnell weiter, wie das Handy sie abnimmt (Warteschlange mit 4 Plätzen). Videos laufen deshalb ohne Zwischenspeicher. Grenzen: 96 offene Anfragen (Gäste zusammen 64, ein Gast 16), 600 Anfragen pro Minute und Adresse.
