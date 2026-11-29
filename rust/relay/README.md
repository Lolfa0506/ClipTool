# ClipTool-Weiterleitung („Unterwegs“)

Kleiner Server, über den die Handy-App von ClipTool auch außerhalb vom WLAN geht – solange der PC an ist und ClipTool läuft.

- ClipTool baut die Verbindung zum Server selbst auf (WebSocket). Am Router muss nichts freigegeben werden.
- Die Clips bleiben auf dem PC. Der Server speichert nichts, er reicht nur Anfragen und Antworten durch.
- Ist der PC aus, zeigt die Seite „Dein PC ist aus“.
- Welche Clips ein Handy sieht, entscheidet der PC: Der Link enthält ein zufälliges 128-Bit-Token. Als PC darf sich nur melden, wer den Schlüssel des Servers kennt.

## Einrichten (z. B. Bot-Hosting.net)

1. Neues Deployment: Anwendung, Quelle „Leer“, Laufzeit Python. 256 MB RAM reichen.
2. `main.py` und `requirements.txt` aus diesem Ordner hochladen. Startdatei ist `main.py`.
3. Unter „Domains“ die HTTPS-Adresse aktivieren, dann starten.
4. Die Adresse einmal im Browser öffnen. In der Konsole steht danach:
   `Verbindungscode (ClipTool > Einstellungen > Handy-App > Unterwegs): https://…#…`
5. Diesen Code in ClipTool unter Einstellungen → ClipTool aufs Handy → „Unterwegs“ einfügen.
   Der QR-Code („QR-Code zeigen“) führt dann über den Server und geht überall.

Der Schlüssel liegt in `agent_key.txt` neben `main.py`. Gesetzt wird er beim ersten Start, oder vorher über die Umgebungsvariable `AGENT_KEY` (mindestens 32 Zeichen). Wer ihn ändert oder löscht, braucht in ClipTool den neuen Code.

Der Port kommt aus `SERVER_PORT` oder `PORT` (sonst 8080).

## Ablauf

| Weg | Zweck |
|---|---|
| `GET /agent/control` (WebSocket, `Authorization: Bearer <Schlüssel>`) | Leitung zum PC: pro Anfrage eine JSON-Nachricht `{"id", "method", "path", "range"}` |
| `GET /agent/data/<id>` (WebSocket, gleicher Schlüssel) | Antwort des PC: erst `{"status", "headers"}`, dann der Inhalt in Stücken |
| `GET /health` | `{"pc": true/false}` |
| alles andere | wird an den PC weitergereicht (GET, HEAD, POST) |

Der Server gibt Stücke nur so schnell weiter, wie das Handy sie abnimmt (Warteschlange mit 4 Plätzen). Videos laufen deshalb ohne Zwischenspeicher. Grenzen: 48 offene Anfragen, 600 Anfragen pro Minute und Adresse.
