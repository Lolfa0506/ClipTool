"""ClipTool relay: makes the phone app reachable from anywhere while the PC is on.

The PC (ClipTool) keeps a WebSocket to this server open ("control"). A request from the phone
is handed to the PC over it; the PC answers on a second WebSocket for that request ("data"):
first the status and headers, then the body in pieces. Nothing is stored here, and the PC
needs no open port. Only a client with AGENT_KEY may act as the PC; which clips a phone may
see is decided on the PC (its link carries a 128-bit token).

Environment: AGENT_KEY (secret, at least 32 characters; without it the server makes one and keeps it
in agent_key.txt), PORT or SERVER_PORT (default 8080). The log shows the connection code for
ClipTool ("https://<this server>#<key>") once the server's address is known (first visit).
"""
import asyncio
import hmac
import json
import logging
import os
import secrets
import time
from pathlib import Path

from aiohttp import WSMsgType, web

KEY_FILE = Path(__file__).with_name("agent_key.txt")


def load_key():
    key = os.environ.get("AGENT_KEY", "").strip()
    if key:
        return key
    try:
        key = KEY_FILE.read_text(encoding="utf-8").strip()
    except OSError:
        key = ""
    if len(key) < 32:
        key = secrets.token_urlsafe(32)
        KEY_FILE.write_text(key, encoding="utf-8")
    return key


KEY = load_key()
PORT = int(os.environ.get("PORT") or os.environ.get("SERVER_PORT") or 8080)
# Requests waiting for the PC at once, and how long the PC gets to start an answer.
MAX_PENDING = 48
ANSWER_WITHIN = 25
# Requests per minute and address (the phone loads a gallery of pictures at once).
PER_MINUTE = 600
# Headers of the PC's answer that are passed on to the phone.
PASS = {"content-type", "content-length", "content-range", "accept-ranges", "content-disposition", "cache-control",
        "content-security-policy", "x-content-type-options", "referrer-policy", "location", "allow"}
SECURITY = {"X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer",
            "Strict-Transport-Security": "max-age=31536000", "X-Frame-Options": "DENY"}

log = logging.getLogger("relay")
state = {"control": None, "since": None}
pending = {}  # id -> asyncio.Queue of answer pieces (None = end)
sockets = {}  # id -> the PC's data WebSocket of that request
hits = {}  # address -> (minute, count)
told = set()  # addresses of this server the connection code was shown for

OFFLINE = """<!doctype html><html lang="de"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"><meta name="theme-color" content="#0b0b0e">
<title>ClipTool</title><style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b0b0e;color:#f4f4f6;
font:16px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;text-align:center;padding:24px}.dot{width:14px;height:14px;border-radius:50%;
background:#6f6f79;margin:0 auto 18px}h1{font-size:20px;margin:0 0 8px}p{color:#a7a7b0;margin:0;max-width:340px}</style></head>
<body><div><div class="dot"></div><h1>Dein PC ist aus</h1><p>ClipTool läuft gerade nicht oder hat keine Verbindung.
Sobald der PC an ist und ClipTool läuft, sind deine Clips hier wieder da.</p>
<p style="margin-top:14px;font-size:14px">Your PC is off – your clips show up again once ClipTool runs.</p></div></body></html>"""


def agent_ok(request):
    auth = request.headers.get("Authorization", "")
    return len(KEY) >= 32 and hmac.compare_digest(auth.encode(), f"Bearer {KEY}".encode())


def too_many(request):
    addr = request.headers.get("X-Forwarded-For", request.remote or "").split(",")[0].strip()
    minute = int(time.time() // 60)
    m, n = hits.get(addr, (minute, 0))
    n = n + 1 if m == minute else 1
    hits[addr] = (minute, n)
    if len(hits) > 5000:
        hits.clear()
    return n > PER_MINUTE


async def control(request):
    """The PC's connection: requests go out over it."""
    if not agent_ok(request):
        raise web.HTTPNotFound()
    ws = web.WebSocketResponse(heartbeat=20, max_msg_size=1 << 16)
    await ws.prepare(request)
    old = state["control"]
    state["control"], state["since"] = ws, time.time()
    if old is not None and not old.closed:
        await old.close()
    log.info("PC connected")
    try:
        async for _ in ws:
            pass  # the PC sends nothing on this one
    finally:
        if state["control"] is ws:
            state["control"] = None
            log.info("PC disconnected")
    return ws


async def data(request):
    """The PC's answer to one request: a text message with status and headers, then the body."""
    if not agent_ok(request):
        raise web.HTTPNotFound()
    rid = request.match_info["id"]
    queue = pending.get(rid)
    # No pings here: the PC only sends on this one (a stalled answer ends by the proxy's timeout).
    ws = web.WebSocketResponse(max_msg_size=1 << 21)
    await ws.prepare(request)
    if queue is None:
        await ws.close()
        return ws
    sockets[rid] = ws
    try:
        async for msg in ws:
            if rid not in pending or msg.type not in (WSMsgType.TEXT, WSMsgType.BINARY):
                break
            # A full queue makes this wait, so the PC sends only as fast as the phone takes it.
            await queue.put(msg.data)
    finally:
        sockets.pop(rid, None)
        if rid in pending:
            # End of the answer (the proxy takes it once it has sent the pieces before).
            try:
                await asyncio.wait_for(queue.put(None), 130)
            except asyncio.TimeoutError:
                pass
    return ws


def tell_code(request):
    """Log the connection code for ClipTool once this server's address is known."""
    host = request.headers.get("X-Forwarded-Host", request.host or "").split(",")[0].strip().lower()
    name = host.split(":")[0]
    # Only a real name (not this machine, not an address), and only the first one: the code is for
    # the owner, who opens the new address right after setting the server up.
    if told or "." not in name or name.replace(".", "").isdigit() or not all(c.isalnum() or c in ".-:" for c in host):
        return
    told.add(host)
    log.warning("ClipTool connection code / Verbindungscode (ClipTool > Einstellungen > Handy-App > Unterwegs): https://%s#%s",
                host, KEY)


async def proxy(request):
    """A request from the phone: handed to the PC, its answer streamed back."""
    tell_code(request)
    ws = state["control"]
    if ws is None or ws.closed:
        return web.Response(status=503, text=OFFLINE, content_type="text/html", headers={**SECURITY, "Cache-Control": "no-store"})
    if request.method not in ("GET", "HEAD", "POST"):
        return web.Response(status=405, headers=SECURITY)
    if too_many(request) or len(pending) >= MAX_PENDING:
        return web.Response(status=429, headers=SECURITY)
    rid = secrets.token_hex(12)
    queue = asyncio.Queue(maxsize=4)
    pending[rid] = queue
    resp = None
    try:
        job = {"id": rid, "method": request.method, "path": request.raw_path, "range": request.headers.get("Range")}
        await ws.send_str(json.dumps(job))
        head = await asyncio.wait_for(queue.get(), ANSWER_WITHIN)
        if not isinstance(head, str):
            return web.Response(status=502, headers=SECURITY)
        meta = json.loads(head)
        headers = {k: v for k, v in meta.get("headers", []) if k.lower() in PASS}
        headers.update(SECURITY)
        resp = web.StreamResponse(status=int(meta.get("status", 502)), headers=headers)
        await resp.prepare(request)
        while True:
            piece = await asyncio.wait_for(queue.get(), 120)
            if piece is None:
                break
            if isinstance(piece, bytes) and request.method != "HEAD":
                await resp.write(piece)  # waits until the phone has taken it
        await resp.write_eof()
        return resp
    except (asyncio.TimeoutError, ConnectionResetError, json.JSONDecodeError, ValueError):
        if resp is None:
            return web.Response(status=504, headers=SECURITY)
        return resp
    finally:
        pending.pop(rid, None)
        # The phone is gone or the answer is complete: end the PC's side of it too.
        while not queue.empty():
            queue.get_nowait()
        sock = sockets.pop(rid, None)
        if sock is not None and not sock.closed:
            await sock.close()


async def health(_request):
    ws = state["control"]
    return web.json_response({"pc": ws is not None and not ws.closed})


def make_app():
    app = web.Application(client_max_size=1 << 16)
    app.router.add_get("/agent/control", control)
    app.router.add_get("/agent/data/{id}", data)
    app.router.add_get("/health", health)
    app.router.add_route("*", "/{tail:.*}", proxy)
    return app


if __name__ == "__main__":
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(message)s")
    if len(KEY) < 32:
        log.warning("AGENT_KEY is shorter than 32 characters: no PC can connect")
    log.warning("Open this server's address once in a browser: the connection code for ClipTool shows up here.")
    web.run_app(make_app(), host="0.0.0.0", port=PORT, access_log=None)
