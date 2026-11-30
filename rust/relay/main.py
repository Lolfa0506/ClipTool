"""ClipTool relay: makes the phone app reachable from anywhere while the PC is on.

The PC (ClipTool) keeps a WebSocket to this server open ("control"). A request from the phone
is handed to the PC over it; the PC answers on a second WebSocket for that request ("data"):
first the status and headers, then the body in pieces. Nothing is stored here, and the PC
needs no open port. Which clips a phone may see is decided on the PC (its link carries a
128-bit token).

Two kinds of PCs:
- The owner's PC: knows AGENT_KEY, answers for "/". No limits.
- Guests (anyone with ClipTool and "Unterwegs" turned on): each PC has made its own secret key
  and answers only for "/p/<id>/", where the id is a hash of that key. Only who has the key can
  be that PC, so nobody sees or takes over anyone else's clips. All PCs share this server's web
  address (origin), so a guest's PC must not bring its own program code to a phone: it could
  look for the links of other PCs there. Pages and scripts are therefore only passed on if they
  are exactly ClipTool's (pages.txt has their hashes), and with this server's own headers.

Environment: AGENT_KEY (secret, at least 32 characters; without it the server makes one and keeps it
in agent_key.txt), PORT or SERVER_PORT (default 8080), GUESTS (guest PCs at once, 0 = none),
GUEST_GB (GB a day for each guest), GUESTS_GB (GB a day for all guests). The log shows the
connection code for the owner's ClipTool ("https://<this server>#<key>") once the server's
address is known (first visit).
"""
import asyncio
import hashlib
import hmac
import ipaddress
import json
import logging
import os
import re
import secrets
import time
from pathlib import Path

from aiohttp import ClientSession, ClientTimeout, WSCloseCode, WSMsgType, web

HERE = Path(__file__).parent
KEY_FILE = HERE / "agent_key.txt"
PAGES_FILE = HERE / "pages.txt"
PAGES_CACHE = HERE / "pages_cache.txt"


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


def number(name, default):
    try:
        return float(os.environ.get(name, "").strip() or default)
    except ValueError:
        return float(default)


KEY = load_key()
PORT = int(os.environ.get("PORT") or os.environ.get("SERVER_PORT") or 8080)
GUESTS = int(number("GUESTS", 50))
GUEST_BYTES = number("GUEST_GB", 5) * 1e9
GUESTS_BYTES = number("GUESTS_GB", 50) * 1e9
# Guest PCs of one address at once, and how often they may connect in a minute.
PER_ADDRESS = 5
CONNECTS_PER_MINUTE = 30
# Requests waiting for a PC at once (all; guests together; one guest), and how long the PC gets
# to start an answer. The owner's PC always has room.
MAX_PENDING = 96
GUESTS_PENDING = 64
GUEST_PENDING = 16
ANSWER_WITHIN = 25
# A PC that was just there (ClipTool restarts, the line drops): wait that long for it.
COMES_BACK = 5
# Requests per minute and address (the phone loads a gallery of pictures at once).
PER_MINUTE = 600
# Headers of the PC's answer that are passed on to the phone.
PASS = {"content-type", "content-length", "content-range", "accept-ranges", "content-disposition", "cache-control",
        "content-security-policy", "x-content-type-options", "referrer-policy", "location", "allow"}
SECURITY = {"X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer",
            "Strict-Transport-Security": "max-age=31536000", "X-Frame-Options": "DENY"}

# --- what a guest's PC may send
GUEST_KEY = re.compile(r"[A-Za-z0-9_-]{43}")
GUEST_PATH = re.compile(r"/p/([0-9a-f]{32})(/.*)", re.S)
GUEST_STATUS = {200, 206, 301, 304, 400, 404, 405, 416, 429, 500, 502, 503}
GUEST_PASS = {"content-length", "content-range", "accept-ranges", "cache-control", "allow"}
# Data: cannot run as a program in a browser (with nosniff).
GUEST_DATA = {"application/json", "image/jpeg", "image/png", "image/gif", "video/mp4"}
# Pages and scripts: only ClipTool's own, byte for byte.
GUEST_PAGES = {"text/html", "text/javascript", "image/svg+xml", "application/manifest+json"}
MAX_PAGE = 512 * 1024
NONCE = re.compile(rb'nonce="[0-9a-f]{32}"')
# Same as in remote.rs (a test there compares them).
PAGE_CSP = ("default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; "
            "img-src 'self'; media-src 'self'; worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; "
            "frame-ancestors 'none'")
CSP_NONE = "default-src 'none'; frame-ancestors 'none'"
# A picture or video opened on its own.
CSP_MEDIA = "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'"
NAME = r"\.(?:mp4|png|jpe?g|gif)"
FILE_NAME = re.compile(r'attachment; filename="[ !#-\[\]-~]*' + NAME + r'"; filename\*=UTF-8' + "''" + r"[A-Za-z0-9._~%-]*" + NAME, re.I)
LOCATION = re.compile(r"/[0-9a-f]{32}/")
# Where the hashes of ClipTool's pages are published with every version.
PAGES_URL = os.environ.get("PAGES_URL", "https://raw.githubusercontent.com/Lolfa0506/ClipTool/main/rust/relay/pages.txt")

log = logging.getLogger("relay")


class Pc:
    """A connected PC. `id`: "" for the owner's, else the guest's part of the address."""

    def __init__(self, pid, ws, addr):
        self.id, self.ws, self.addr = pid, ws, addr


class Answer:
    """A request waiting for its answer. `queue`: pieces of the answer (None = end)."""

    def __init__(self, pid):
        self.pc, self.queue, self.sock = pid, asyncio.Queue(maxsize=4), None


pcs = {}  # id -> Pc
left = {}  # id -> when that PC went away
pending = {}  # id of the request -> Answer
hits = {}  # what is counted -> (minute, count)
told = set()  # addresses of this server the connection code was shown for
used = {"day": "", "all": 0}  # bytes sent for guests today ("all", and by id)
official = {"hashes": set(), "at": -1e9, "lock": None}

PAGE = """<!doctype html><html lang="de"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"><meta name="theme-color" content="#0b0b0e">
<title>ClipTool</title><style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b0b0e;color:#f4f4f6;
font:16px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;text-align:center;padding:24px}.dot{width:14px;height:14px;border-radius:50%;
background:#6f6f79;margin:0 auto 18px}h1{font-size:20px;margin:0 0 8px}p{color:#a7a7b0;margin:0;max-width:340px}</style></head>
<body><div><div class="dot"></div><h1>{title}</h1><p>{text}</p>
<p style="margin-top:14px;font-size:14px">{english}</p></div></body></html>"""


def make_page(title, text, english):
    return PAGE.replace("{title}", title).replace("{text}", text).replace("{english}", english)


OFFLINE = make_page("Dein PC ist aus", "ClipTool läuft gerade nicht oder hat keine Verbindung. Sobald der PC an ist und ClipTool "
                    "läuft, sind deine Clips hier wieder da.", "Your PC is off – your clips show up again once ClipTool runs.")
UNKNOWN = make_page("Bitte ClipTool aktualisieren", "Der Server kennt diese Version von ClipTool nicht. Installiere am PC das neueste "
                    "Update.", "Please update ClipTool on your PC – the server does not know this version.")
LIMIT = make_page("Tageslimit erreicht", "Für heute ist das Datenvolumen unterwegs aufgebraucht. Morgen geht es weiter, im WLAN "
                  "sofort.", "Daily limit reached – it goes on tomorrow, and on Wi-Fi right away.")


def info_page(status, html):
    return web.Response(status=status, text=html, content_type="text/html",
                        headers={**SECURITY, "Cache-Control": "no-store",
                                 "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'"})


def address(request):
    """Who asks, for the limits by address. The hosting's edge sets the first one; its own
    machines add theirs behind it, so the last one is the same for everybody."""
    addr = request.headers.get("X-Forwarded-For", request.remote or "").split(",")[0].strip()
    try:
        ip = ipaddress.ip_address(addr)
    except ValueError:
        return addr[:64]
    # One home has a whole /64 of IPv6 addresses.
    return str(ipaddress.ip_network((ip, 64), strict=False)) if ip.version == 6 else str(ip)


def too_many(what, limit):
    minute = int(time.time() // 60)
    m, n = hits.get(what, (minute, 0))
    n = n + 1 if m == minute else 1
    hits[what] = (minute, n)
    if len(hits) > 5000:
        hits.clear()
    return n > limit


# ------------------------------------------------------------------ the PCs
def bearer(request):
    auth = request.headers.get("Authorization", "")
    return auth[7:] if auth.startswith("Bearer ") else ""


def owner_id(request):
    ok = len(KEY) >= 32 and hmac.compare_digest(bearer(request).encode(), KEY.encode())
    return "" if ok else None


def guest_id(request):
    """The id of a guest's PC. It follows from its key, so nobody else can claim it."""
    key = bearer(request)
    if GUESTS <= 0 or not GUEST_KEY.fullmatch(key):
        return None
    return hashlib.sha256(b"cliptool-pc:" + key.encode()).hexdigest()[:32]


async def control(request):
    """The owner's PC: requests go out over this connection."""
    pid = owner_id(request)
    if pid is None:
        raise web.HTTPNotFound()
    return await serve(request, pid)


async def guest_control(request):
    pid = guest_id(request)
    if pid is None:
        raise web.HTTPNotFound()
    addr = address(request)
    if too_many(("connect", addr), CONNECTS_PER_MINUTE):
        return web.Response(status=429, headers=SECURITY)
    others = [p for p in pcs.values() if p.id and p.id != pid]
    if len(others) >= GUESTS or sum(p.addr == addr for p in others) >= PER_ADDRESS:
        return web.Response(status=503, headers=SECURITY)
    return await serve(request, pid)


async def serve(request, pid):
    ws = web.WebSocketResponse(heartbeat=20, max_msg_size=1 << 16)
    await ws.prepare(request)
    pc, old = Pc(pid, ws, address(request)), pcs.get(pid)
    pcs[pid] = pc
    if old is not None and not old.ws.closed:
        await old.ws.close()
    who = "guest" if pid else "PC"
    log.info("%s connected (%d guests)", who, sum(1 for p in pcs if p))
    try:
        async for _ in ws:
            pass  # the PC sends nothing on this one
    finally:
        if pcs.get(pid) is pc:
            del pcs[pid]
            if len(left) > 1000:
                left.clear()
            left[pid] = time.monotonic()
            log.info("%s disconnected (%d guests)", who, sum(1 for p in pcs if p))
    return ws


async def data(request):
    return await take(request, owner_id(request), 1 << 21)


async def guest_data(request):
    return await take(request, guest_id(request), 1 << 18)


async def take(request, pid, max_size):
    """A PC's answer to one request: a text message with status and headers, then the body."""
    if pid is None:
        raise web.HTTPNotFound()
    rid = request.match_info["id"]
    answer = pending.get(rid)
    # No pings here: the PC only sends on this one (a stalled answer ends by the proxy's timeout).
    ws = web.WebSocketResponse(max_msg_size=max_size)
    await ws.prepare(request)
    # Only the PC that was asked may answer, and only once.
    if answer is None or answer.pc != pid or answer.sock is not None:
        await ws.close()
        return ws
    answer.sock = ws
    try:
        async for msg in ws:
            if rid not in pending or msg.type not in (WSMsgType.TEXT, WSMsgType.BINARY):
                break
            # A full queue makes this wait, so the PC sends only as fast as the phone takes it.
            await answer.queue.put(msg.data)
    finally:
        if rid in pending:
            # End of the answer (the proxy takes it once it has sent the pieces before).
            try:
                await asyncio.wait_for(answer.queue.put(None), 130)
            except asyncio.TimeoutError:
                pass
    return ws


async def connected(pid):
    """The PC with that id; one that was there a moment ago gets a few seconds to come back."""
    end = left.get(pid, -1e9) + COMES_BACK
    while True:
        pc = pcs.get(pid)
        if pc is not None and not pc.ws.closed:
            return pc
        if time.monotonic() >= end:
            return None
        await asyncio.sleep(0.2)


# -------------------------------------------------------------- the phones
def tell_code(request):
    """Log the connection code for ClipTool once this server's address is known."""
    host = request.headers.get("X-Forwarded-Host", request.host or "").split(",")[0].strip().lower()
    name = host.split(":")[0]
    # Only a real name (not this machine, not an address), and only the first one: the code is for
    # the owner, who opens the new address right after setting the server up.
    if told or "." not in name or name.replace(".", "").isdigit() or not all(c.isalnum() or c in ".-:" for c in host):
        return
    told.add(host)
    log.warning("ClipTool connection code / Verbindungscode (ClipTool > Einstellungen > Handy-App > Eigener Server): https://%s#%s",
                host, KEY)


def today():
    day = time.strftime("%Y-%m-%d", time.gmtime())
    if used["day"] != day:
        used.clear()
        used.update({"day": day, "all": 0})
    return used


def over_limit(pid):
    u = today()
    return bool(pid) and (u.get(pid, 0) >= GUEST_BYTES or u["all"] >= GUESTS_BYTES)


def count(pid, n):
    if pid:
        u = today()
        u[pid] = u.get(pid, 0) + n
        u["all"] += n


def read_head(head):
    """Status and headers of a PC's answer (names in lower case)."""
    if not isinstance(head, str) or len(head) > 16384:
        raise ValueError("no head")
    meta = json.loads(head)
    if not isinstance(meta, dict) or type(meta.get("status")) is not int or not isinstance(meta.get("headers", []), list):
        raise ValueError("bad head")
    headers = {}
    for pair in meta.get("headers", []):
        if isinstance(pair, list) and len(pair) == 2 and all(isinstance(s, str) for s in pair):
            headers[pair[0].lower()] = pair[1]
    return meta["status"], headers


async def proxy(request):
    """A request from the phone: handed to its PC, the answer streamed back."""
    tell_code(request)
    path, pid = request.raw_path, ""
    if path.startswith("/p/"):
        m = GUEST_PATH.fullmatch(path)
        pid, path = m.groups() if m else (None, path)
    pc = None
    if pid is not None:
        if too_many(("phone", address(request)), PER_MINUTE):
            return web.Response(status=429, headers=SECURITY)
        pc = await connected(pid)
    if pc is None:
        return info_page(503, OFFLINE)
    if request.method not in ("GET", "HEAD", "POST"):
        return web.Response(status=405, headers=SECURITY)
    if len(pending) >= MAX_PENDING:
        return web.Response(status=429, headers=SECURITY)
    if pid:
        if over_limit(pid):
            return info_page(429, LIMIT)
        guests = [a for a in pending.values() if a.pc]
        if len(guests) >= GUESTS_PENDING or sum(a.pc == pid for a in guests) >= GUEST_PENDING:
            return web.Response(status=429, headers=SECURITY)
    rid = secrets.token_hex(12)
    answer = pending[rid] = Answer(pid)
    out = []  # the response, once it has begun
    try:
        job = {"id": rid, "method": request.method, "path": path, "range": request.headers.get("Range")}
        await asyncio.wait_for(pc.ws.send_str(json.dumps(job)), 15)
        status, headers = read_head(await asyncio.wait_for(answer.queue.get(), ANSWER_WITHIN))
        if pid:
            return await guest_answer(request, answer, status, headers, out)
        passed = {k.title(): v for k, v in headers.items() if k in PASS}
        passed.update(SECURITY)
        return await stream(request, answer, status, passed, out)
    except (asyncio.TimeoutError, ConnectionError, ValueError):
        if out:
            cut(request)
            return out[0]
        return web.Response(status=504, headers=SECURITY)
    finally:
        pending.pop(rid, None)
        # The phone is gone or the answer is complete: end the PC's side of it too.
        while not answer.queue.empty():
            answer.queue.get_nowait()
        if answer.sock is not None and not answer.sock.closed:
            await answer.sock.close()


def cut(request):
    """End the connection: the answer is not complete, and the phone must not wait for the rest."""
    if request.transport is not None:
        request.transport.abort()


async def stream(request, answer, status, headers, out):
    resp = web.StreamResponse(status=status, headers=headers)
    out.append(resp)
    await resp.prepare(request)
    missing = int(headers["Content-Length"]) if headers.get("Content-Length", "").isdigit() and request.method != "HEAD" else 0
    if status == 304:
        missing = 0
    while True:
        piece = await asyncio.wait_for(answer.queue.get(), 120)
        if piece is None:
            break
        if isinstance(piece, bytes) and request.method != "HEAD":
            count(answer.pc, len(piece))
            if over_limit(answer.pc):
                break
            await resp.write(piece)  # waits until the phone has taken it
            missing -= len(piece)
    if missing > 0:
        cut(request)
        return resp
    await resp.write_eof()
    return resp


# --------------------------------------------------- answers of a guest's PC
async def guest_answer(request, answer, status, headers, out):
    """Only what cannot run as a program on the phone, or is exactly ClipTool's, and never with
    headers of the guest's PC that decide how a browser treats it."""
    if status not in GUEST_STATUS:
        return web.Response(status=502, headers=SECURITY)
    passed = {k.title(): v for k, v in headers.items() if k in GUEST_PASS}
    passed.update(SECURITY)
    ctype = headers.get("content-type", "").split(";")[0].strip().lower()
    if status == 301 and LOCATION.fullmatch(headers.get("location", "")):
        return web.Response(status=301, headers={**SECURITY, "Location": f"/p/{answer.pc}{headers['location']}"})
    if ctype in GUEST_DATA and status in (200, 206, 429):
        passed["Content-Type"] = ctype + ("; charset=utf-8" if ctype == "application/json" else "")
        passed["Content-Security-Policy"] = CSP_NONE if ctype == "application/json" else CSP_MEDIA
        if FILE_NAME.fullmatch(headers.get("content-disposition", "")):
            passed["Content-Disposition"] = headers["content-disposition"]
        return await stream(request, answer, status, passed, out)
    if ctype in GUEST_PAGES and status == 200:
        return await guest_page(request, answer, ctype, headers.get("cache-control", ""))
    # Errors need no body.
    keep = {k: v for k, v in passed.items() if k not in ("Content-Length", "Accept-Ranges")}
    return web.Response(status=status if status >= 400 or status == 304 else 502, headers=keep)


async def guest_page(request, answer, ctype, cache):
    body = bytearray()
    while True:
        piece = await asyncio.wait_for(answer.queue.get(), ANSWER_WITHIN)
        if piece is None:
            break
        if isinstance(piece, bytes):
            body += piece
            if len(body) > MAX_PAGE:
                return info_page(502, UNKNOWN)
    count(answer.pc, len(body))
    headers = {**SECURITY, "Cache-Control": "no-cache" if cache == "no-cache" else "no-store", "Content-Security-Policy": CSP_NONE}
    if request.method == "HEAD":
        return web.Response(status=200, content_type=ctype, headers=headers)
    # The page's scripts carry a one-time number. It becomes this server's, so only they run.
    body = NONCE.sub(b'nonce=""', bytes(body)) if ctype == "text/html" else bytes(body)
    if not await is_official(hashlib.sha256(ctype.encode() + b"\n" + body).hexdigest()):
        return info_page(502, UNKNOWN)
    if ctype == "text/html":
        nonce = secrets.token_hex(16)
        body = body.replace(b'nonce=""', b'nonce="%s"' % nonce.encode())
        headers["Content-Security-Policy"] = PAGE_CSP.replace("{nonce}", nonce)
    return web.Response(status=200, body=body, content_type=ctype, charset="utf-8", headers=headers)


def read_pages(text):
    return {m.group(1) for m in re.finditer(r"^([0-9a-f]{64})\b", text, re.M)}


async def is_official(digest):
    """Is that one of ClipTool's pages? The list is fetched again when it might be too old."""
    if digest in official["hashes"]:
        return True
    async with official["lock"]:
        if digest not in official["hashes"] and time.monotonic() - official["at"] > 60:
            await load_pages()
    return digest in official["hashes"]


async def load_pages():
    official["at"] = time.monotonic()
    try:
        if PAGES_URL.startswith("https://"):
            async with ClientSession(timeout=ClientTimeout(total=10)) as http, http.get(PAGES_URL) as r:
                r.raise_for_status()
                text = (await r.read())[: 1 << 18].decode("utf-8")
        else:
            text = Path(PAGES_URL).read_text(encoding="utf-8")
        new = read_pages(text)
        if new:
            official["hashes"] = new
            try:
                PAGES_CACHE.write_text("\n".join(sorted(new)), encoding="utf-8")
            except OSError:
                pass
        log.info("%d ClipTool pages known", len(new))
    except Exception as e:  # the server goes on with the pages it knows
        log.warning("list of ClipTool's pages not loaded: %s", e)


async def started(_app):
    official["lock"] = asyncio.Lock()
    for file in (PAGES_FILE, PAGES_CACHE):
        try:
            official["hashes"] |= read_pages(file.read_text(encoding="utf-8"))
        except OSError:
            pass
    if GUESTS > 0:
        await load_pages()


async def stopping(_app):
    """The PCs hold their connection open: without this a restart waits a minute for them."""
    socks = [pc.ws for pc in pcs.values()] + [a.sock for a in pending.values() if a.sock is not None]
    await asyncio.gather(*(ws.close(code=WSCloseCode.GOING_AWAY) for ws in socks), return_exceptions=True)


async def health(_request):
    pc = pcs.get("")
    return web.json_response({"pc": pc is not None and not pc.ws.closed})


def make_app():
    app = web.Application(client_max_size=1 << 16)
    app.on_startup.append(started)
    app.on_shutdown.append(stopping)
    app.router.add_get("/agent/control", control)
    app.router.add_get("/agent/data/{id}", data)
    app.router.add_get("/pc/control", guest_control)
    app.router.add_get("/pc/data/{id}", guest_data)
    app.router.add_get("/health", health)
    app.router.add_route("*", "/{tail:.*}", proxy)
    return app


if __name__ == "__main__":
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(message)s")
    if len(KEY) < 32:
        log.warning("AGENT_KEY is shorter than 32 characters: the owner's PC cannot connect")
    log.warning("Open this server's address once in a browser: the connection code for ClipTool shows up here.")
    web.run_app(make_app(), host="0.0.0.0", port=PORT, access_log=None)
