"""ClipTool relay: makes the phone app reachable from anywhere while the PC is on.

The PC (ClipTool) keeps a WebSocket to this server open ("control"). A request from the phone
is handed to the PC over it; the PC answers on a second WebSocket for that request ("data"):
first the status and headers, then the body in pieces. Nothing is stored here, and the PC
needs no open port. Which clips a phone may see is decided on the PC (its link carries a
128-bit token). The PC also says the SHA-256 of that token: a request without the right one is
turned away here and costs neither a place nor the PC anything.

Two kinds of PCs:
- The owner's PC: knows AGENT_KEY, answers for "/". No daily volume, and always a place.
- Guests (anyone with ClipTool and "Unterwegs" turned on): each PC has made its own secret key
  and answers only for "/p/<id>/", where the id is a hash of that key. Only who has the key can
  be that PC, so nobody sees or takes over anyone else's clips. All PCs share this server's web
  address (origin), so a PC must not bring its own program code to a phone: it could look for
  the links of other PCs there. Pages and scripts are therefore only passed on if they are
  exactly ClipTool's (pages.txt has their hashes), and with this server's own headers. That
  goes for the owner's PC too: a stolen AGENT_KEY is then of no use against the others.

Guests and phones are strangers. One of them must not be able to use up what the others need:
places, memory, the processor or the daily volume.

Environment: AGENT_KEY (secret, at least 32 characters; without it the server makes one and keeps it
in agent_key.txt), PORT or SERVER_PORT (default 8080), GUESTS (guest PCs at once, 0 = none),
GUEST_GB (GB a day for each guest), GUESTS_GB (GB a day for all guests). The connection code for
the owner's ClipTool is "https://<address of this server>#<key>"; the log shows the key when it
was just made, or with SHOW_CODE=1.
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
    """(key, made just now)"""
    key = os.environ.get("AGENT_KEY", "").strip()
    if key:
        return key, False
    try:
        key = KEY_FILE.read_text(encoding="utf-8").strip()
    except OSError:
        key = ""
    if len(key) >= 32:
        return key, False
    key = secrets.token_urlsafe(32)
    KEY_FILE.write_text(key, encoding="utf-8")
    return key, True


def number(name, default):
    try:
        return float(os.environ.get(name, "").strip() or default)
    except ValueError:
        return float(default)


KEY, NEW_KEY = load_key()
PORT = int(os.environ.get("PORT") or os.environ.get("SERVER_PORT") or 8080)
GUESTS = int(number("GUESTS", 50))
GUEST_BYTES = number("GUEST_GB", 5) * 1e9
GUESTS_BYTES = number("GUESTS_GB", 50) * 1e9
# All guest PCs of one address together (a new key is made quickly, a new address is not).
ADDRESS_BYTES = GUEST_BYTES * 2
# Guest PCs of one address at once, and how often they may connect in a minute.
PER_ADDRESS = 5
CONNECTS_PER_MINUTE = 30
# Requests waiting for a PC at once: all; guests together; the guests of one address, as long as
# there is room (ROOMY) and when it gets tight. The owner's PC always has room.
MAX_PENDING = 96
GUESTS_PENDING = 64
GUEST_PENDING = 16
ROOMY = 32
GUEST_TIGHT = 4
# A phone waits that long for a place (its gallery asks for several pictures at once).
PLACE_WITHIN = 4
# Requests of one visitor at once (to one PC; to all: many phones share an address in mobile
# networks), and in a minute (the phone loads a gallery of pictures at once).
VISITOR_OPEN = 16
VISITOR_ALL = 48
PER_MINUTE = 600
# How long the PC gets to start an answer, and what is too slow afterwards: one piece to or from
# the phone or PC; all the waiting for the PC, and the whole answer, beyond what the bytes explain
# (bytes a second; a large clip over a slow line may take hours, as long as it moves).
ANSWER_WITHIN = 25
PIECE_WITHIN = 60
SLOWEST = 2048
LONGEST = 1800
SLOWEST_ALL = 16384
# A PC that was just there (ClipTool restarts, the line drops): wait that long for it.
COMES_BACK = 5
# Largest message of a PC (ClipTool sends 64 KB at once), and pieces waiting for the phone.
MAX_PIECE = 1 << 17
QUEUE = 2
SECURITY = {"X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer",
            "Strict-Transport-Security": "max-age=31536000", "X-Frame-Options": "DENY"}

# --- what a PC may send
GUEST_KEY = re.compile(r"[A-Za-z0-9_-]{43}")
GUEST_PATH = re.compile(r"/p/([0-9a-f]{32})(/.*)", re.S)
HASH = re.compile(r"[0-9a-f]{64}")
STATUS = {200, 206, 301, 304, 400, 404, 405, 416, 429, 500, 502, 503}
# Data: cannot run as a program in a browser (with nosniff).
DATA = {"application/json", "image/jpeg", "image/png", "image/gif", "video/mp4"}
# Pages and scripts: only ClipTool's own, byte for byte.
PAGES = {"text/html", "text/javascript", "image/svg+xml", "application/manifest+json"}
MAX_PAGE = 512 * 1024
NONCE = re.compile(rb'nonce="[0-9a-f]{32}"')
# Same as in remote.rs (a test there compares them).
PAGE_CSP = ("default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; "
            "img-src 'self'; media-src 'self'; worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; "
            "frame-ancestors 'none'")
CSP_NONE = "default-src 'none'; frame-ancestors 'none'"
# A picture or video opened on its own.
CSP_MEDIA = "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'"
# Headers with a meaning for proxies and browsers: only in the one form ClipTool sends.
LENGTH = re.compile(r"[0-9]{1,15}")
CONTENT_RANGE = re.compile(r"bytes (?:[0-9]{1,15}-[0-9]{1,15}|\*)/[0-9]{1,15}")
RANGE = re.compile(r"bytes=[0-9, -]{1,190}")
CACHE = {"no-store", "no-cache", "private, max-age=86400"}
NAME = r"\.(?:mp4|png|jpe?g|gif)"
FILE_NAME = re.compile(r'attachment; filename="[ !#-\[\]-~]*' + NAME + r'"; filename\*=UTF-8' + "''" + r"[A-Za-z0-9._~%-]*" + NAME, re.I)
LOCATION = re.compile(r"/[0-9a-f]{32}/")
# Where the hashes of ClipTool's pages are published with every version.
PAGES_URL = os.environ.get("PAGES_URL", "https://raw.githubusercontent.com/Lolfa0506/ClipTool/main/rust/relay/pages.txt")

log = logging.getLogger("relay")


class Pc:
    """A connected PC. `id`: "" for the owner's, else the guest's part of the address. `token`:
    SHA-256 of the token in its links ("" from versions before 2.13)."""

    def __init__(self, pid, ws, addr, token):
        self.id, self.ws, self.addr, self.token = pid, ws, addr, token


class Answer:
    """A request waiting for its answer. `queue`: pieces of the answer (None = end)."""

    def __init__(self, pc):
        self.pc, self.addr = pc.id, pc.addr
        self.queue, self.sock = asyncio.Queue(maxsize=QUEUE), None


pcs = {}  # id -> Pc
left = {}  # id -> when that PC went away
pending = {}  # id of the request -> Answer
visitors = {}  # address, and (address, PC) -> requests open right now
hits = {"minute": 0}  # this minute: what is counted -> count
used = {"day": "", "all": 0}  # bytes sent for guests today ("all", by id and by address)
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


def refuse(status, close=False):
    resp = web.Response(status=status, headers=SECURITY)
    if close:
        resp.force_close()
    return resp


def address(request, v6=64):
    """Who asks, for the limits by address. The hosting's edge sets the first one (what a visitor
    claims does not get through); its own machines add theirs behind it."""
    addr = request.headers.get("X-Forwarded-For", request.remote or "").split(",")[0].strip()
    try:
        ip = ipaddress.ip_address(addr)
    except ValueError:
        return addr[:64]
    if ip.version == 6 and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    # One phone has a /64 of IPv6 addresses, one home usually a /56.
    return str(ipaddress.ip_network((ip, v6), strict=False)) if ip.version == 6 else str(ip)


def too_many(what, limit):
    minute = int(time.time() // 60)
    if hits["minute"] != minute:
        hits.clear()
        hits["minute"] = minute
    n = hits.get(what, 0) + 1
    if n > 1 or len(hits) < 50000:
        hits[what] = n
    return n > limit


# ------------------------------------------------------------------ the PCs
def bearer(request):
    auth = request.headers.get("Authorization", "")
    return auth[7:] if auth.startswith("Bearer ") and auth.isascii() else ""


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
        return refuse(404, close=True)
    return await serve(request, pid, address(request, 56))


async def guest_control(request):
    pid = guest_id(request)
    if pid is None:
        return refuse(404, close=True)
    addr = address(request, 56)
    if too_many(("connect", addr), CONNECTS_PER_MINUTE):
        return refuse(429, close=True)
    others = [p for p in pcs.values() if p.id and p.id != pid]
    if len(others) >= GUESTS or sum(p.addr == addr for p in others) >= PER_ADDRESS:
        return refuse(503, close=True)
    return await serve(request, pid, addr)


def websocket(**more):
    # No compression: a small message could become a large one here, or much work.
    return web.WebSocketResponse(compress=False, timeout=2, **more)


async def serve(request, pid, addr):
    token = request.headers.get("X-Token-Hash", "")
    ws = websocket(heartbeat=20, autoping=False, max_msg_size=1 << 12)
    pc, old = Pc(pid, ws, addr, token if HASH.fullmatch(token) else ""), pcs.get(pid)
    await ws.prepare(request)
    pcs[pid] = pc
    who = "guest" if pid else "PC"
    log.info("%s connected (%d guests)", who, sum(1 for p in pcs if p))
    start, n = time.monotonic(), 0
    try:
        if old is not None and not old.ws.closed:
            await hang_up(old.ws)
        async for msg in ws:
            # The PC only answers pings here (one in 20 s), everything else is not ClipTool.
            n += 1
            if msg.type is not WSMsgType.PONG or n > 60 + (time.monotonic() - start):
                cut(request)  # at once: a polite end would read on meanwhile
                break
    finally:
        if pcs.get(pid) is pc:
            del pcs[pid]
            if len(left) > 1000:
                left.clear()
            left[pid] = time.monotonic()
            log.info("%s disconnected (%d guests)", who, sum(1 for p in pcs if p))
        await hang_up(ws)
    return ws


async def hang_up(ws):
    """Close, but not at any price: a PC that takes nothing any more must not hold us up."""
    try:
        await asyncio.wait_for(ws.close(), 5)
    except (asyncio.TimeoutError, ConnectionError, RuntimeError):
        pass


async def data(request):
    return await take(request, owner_id(request))


async def guest_data(request):
    return await take(request, guest_id(request))


async def take(request, pid):
    """A PC's answer to one request: a text message with status and headers, then the body."""
    rid = request.match_info["id"]
    answer = pending.get(rid) if pid is not None else None
    # Only the PC that was asked may answer, and only once. Nobody else gets a connection at all.
    if answer is None or answer.pc != pid or answer.sock is not None:
        return refuse(404, close=True)
    # No pings here: the PC only sends on this one (a stalled answer ends by the proxy's timeouts).
    ws = answer.sock = websocket(autoping=False, max_msg_size=MAX_PIECE)
    await ws.prepare(request)
    n = size = 0
    try:
        async for msg in ws:
            n += 1
            # The head, then pieces of the body; no crumbs (they cost more than they carry).
            good = msg.type is WSMsgType.TEXT if n == 1 else msg.type is WSMsgType.BINARY and msg.data
            if rid not in pending:
                break
            size += len(msg.data) if good else 0
            if not good or n > 256 + size / 1024:
                cut(request)
                break
            # A full queue makes this wait, so the PC sends only as fast as the phone takes it.
            await answer.queue.put(msg.data)
    finally:
        if rid in pending:
            # End of the answer (the proxy takes it once it has sent the pieces before).
            try:
                await asyncio.wait_for(answer.queue.put(None), PIECE_WITHIN + 10)
            except asyncio.TimeoutError:
                pass
        await hang_up(ws)
    return ws


async def connected(pid, request):
    """The PC with that id; one that was there a moment ago gets a few seconds to come back."""
    end = left.get(pid, -1e9) + COMES_BACK
    while True:
        pc = pcs.get(pid)
        if pc is not None and not pc.ws.closed:
            return pc
        if time.monotonic() >= end or gone(request):
            return None
        await asyncio.sleep(0.2)


# -------------------------------------------------------------- the phones
def gone(request):
    return request.transport is None or request.transport.is_closing()


def today():
    day = time.strftime("%Y-%m-%d", time.gmtime())
    if used["day"] != day:
        used.clear()
        used.update({"day": day, "all": 0})
    return used


def over_limit(answer_or_pc, pid):
    u = today()
    return bool(pid) and (u.get(pid, 0) >= GUEST_BYTES or u["all"] >= GUESTS_BYTES or u.get("@" + answer_or_pc.addr, 0) >= ADDRESS_BYTES)


def count(answer, n):
    if answer.pc:
        u = today()
        for k in (answer.pc, "@" + answer.addr, "all"):
            u[k] = u.get(k, 0) + n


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
    path, pid = request.raw_path, ""
    if len(path) > 2048 or not path.isascii() or not path.startswith("/"):
        return refuse(400)
    if path.startswith("/p/"):
        m = GUEST_PATH.fullmatch(path)
        if not m:
            return info_page(503, OFFLINE)
        pid, path = m.groups()
    if request.method not in ("GET", "HEAD", "POST"):
        return refuse(405)
    addr = address(request)
    both = (addr, pid)
    if too_many(("phone", addr), PER_MINUTE) or visitors.get(addr, 0) >= VISITOR_ALL or visitors.get(both, 0) >= VISITOR_OPEN:
        return refuse(429)
    for k in (addr, both):
        visitors[k] = visitors.get(k, 0) + 1
    try:
        return await ask(request, pid, path)
    finally:
        for k in (addr, both):
            visitors[k] -= 1
            if not visitors[k]:
                del visitors[k]


def right_token(pc, path):
    """Does the path start with the token of that PC's links? (Versions before 2.13 say themselves.)"""
    token = path[1:].partition("?")[0].partition("/")[0]
    return not pc.token or hmac.compare_digest(hashlib.sha256(token.encode()).hexdigest(), pc.token)


def has_place(pc):
    """Is there a place for one more request to that PC?"""
    if len(pending) >= MAX_PENDING:
        return False
    if not pc.id:
        return True
    guests = [a for a in pending.values() if a.pc]
    room = GUEST_PENDING if len(guests) < ROOMY else GUEST_TIGHT
    return len(guests) < GUESTS_PENDING and sum(a.addr == pc.addr for a in guests) < room


async def ask(request, pid, path):
    pc = await connected(pid, request)
    if pc is None:
        return info_page(503, OFFLINE)
    if not right_token(pc, path):
        return refuse(404)
    if pid and over_limit(pc, pid):
        return info_page(429, LIMIT)
    end = time.monotonic() + PLACE_WITHIN
    while not has_place(pc):
        if time.monotonic() >= end or gone(request):
            return refuse(429)
        await asyncio.sleep(0.1)
    rid = secrets.token_hex(12)
    answer = pending[rid] = Answer(pc)
    out = []  # the response, once it has begun
    try:
        want = request.headers.get("Range")
        job = {"id": rid, "method": request.method, "path": path, "range": want if want and RANGE.fullmatch(want) else None}
        await asyncio.wait_for(pc.ws.send_str(json.dumps(job)), 10)
        status, headers = read_head(await first(answer, request))
        return await reply(request, answer, status, headers, out)
    except (asyncio.TimeoutError, ConnectionError, ValueError, RecursionError):
        if out:
            cut(request)
            return out[0]
        return refuse(504)
    finally:
        pending.pop(rid, None)
        # The phone is gone or the answer is complete: end the PC's side of it too.
        while not answer.queue.empty():
            answer.queue.get_nowait()
        if answer.sock is not None and answer.sock.prepared and not answer.sock.closed:
            await hang_up(answer.sock)


async def first(answer, request):
    """The start of the answer; a phone that is gone does not keep its place."""
    end = time.monotonic() + ANSWER_WITHIN
    while time.monotonic() < end and not gone(request):
        try:
            return await asyncio.wait_for(answer.queue.get(), 0.5)
        except asyncio.TimeoutError:
            pass
    raise asyncio.TimeoutError


def cut(request):
    """End the connection: the answer is not complete, and the phone must not wait for the rest."""
    if request.transport is not None:
        request.transport.abort()


async def reply(request, answer, status, headers, out):
    """Only what cannot run as a program on the phone, or is exactly ClipTool's, and never with
    headers of the PC that decide how a browser or proxy treats it."""
    if status not in STATUS:
        return refuse(502)
    ctype = headers.get("content-type", "").split(";")[0].strip().lower()
    if status == 301 and LOCATION.fullmatch(headers.get("location", "")):
        prefix = f"/p/{answer.pc}" if answer.pc else ""
        return web.Response(status=301, headers={**SECURITY, "Location": prefix + headers["location"]})
    cache = headers.get("cache-control", "")
    if ctype in DATA and status in (200, 206, 429):
        length = headers.get("content-length", "")
        if not LENGTH.fullmatch(length):
            return refuse(502)
        passed = {**SECURITY, "Cache-Control": cache if cache in CACHE else "no-store", "Content-Length": str(int(length)),
                  "Content-Type": ctype + ("; charset=utf-8" if ctype == "application/json" else ""),
                  "Content-Security-Policy": CSP_NONE if ctype == "application/json" else CSP_MEDIA}
        if headers.get("accept-ranges") == "bytes":
            passed["Accept-Ranges"] = "bytes"
        if status == 206:
            if not CONTENT_RANGE.fullmatch(headers.get("content-range", "")):
                return refuse(502)
            passed["Content-Range"] = headers["content-range"]
        if FILE_NAME.fullmatch(headers.get("content-disposition", "")):
            passed["Content-Disposition"] = headers["content-disposition"]
        return await stream(request, answer, status, passed, int(length), out)
    if ctype in PAGES and status == 200:
        return await asyncio.wait_for(page(request, answer, ctype, cache), ANSWER_WITHIN)
    # Errors need no body.
    if status == 416 and CONTENT_RANGE.fullmatch(headers.get("content-range", "")):
        return web.Response(status=416, headers={**SECURITY, "Content-Range": headers["content-range"]})
    return refuse(status if status >= 400 or status == 304 else 502)


async def stream(request, answer, status, headers, length, out):
    resp = web.StreamResponse(status=status, headers=headers)
    out.append(resp)
    await resp.prepare(request)
    if request.method == "HEAD" or not length:
        await resp.write_eof()
        return resp
    start, waited, sent = time.monotonic(), 0.0, 0
    while sent < length:
        t = time.monotonic()
        piece = await asyncio.wait_for(answer.queue.get(), PIECE_WITHIN)
        waited += time.monotonic() - t
        if not isinstance(piece, bytes):
            break
        piece = piece[: length - sent]
        await asyncio.wait_for(resp.write(piece), PIECE_WITHIN)  # waits until the phone has taken it
        sent += len(piece)
        count(answer, len(piece))
        if over_limit(answer, answer.pc) or waited > PIECE_WITHIN + sent / SLOWEST or time.monotonic() - start > LONGEST + sent / SLOWEST_ALL:
            break
    if sent < length:
        cut(request)
    else:
        await resp.write_eof()
    return resp


async def page(request, answer, ctype, cache):
    body = bytearray()
    while request.method != "HEAD":
        piece = await answer.queue.get()
        if not isinstance(piece, bytes):
            break
        body += piece
        if len(body) > MAX_PAGE:
            return info_page(502, UNKNOWN)
    count(answer, len(body))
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


# ------------------------------------------------------- ClipTool's pages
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
            async with ClientSession(timeout=ClientTimeout(total=10)) as http, http.get(PAGES_URL, allow_redirects=False) as r:
                r.raise_for_status()
                body = b""
                async for chunk in r.content.iter_chunked(1 << 16):
                    body += chunk
                    if len(body) > 1 << 18:
                        raise ValueError("too long")
                text = body.decode("utf-8")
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
    await load_pages()


async def stopping(_app):
    """The PCs hold their connection open: without this a restart waits a minute for them."""
    socks = [pc.ws for pc in pcs.values()] + [a.sock for a in pending.values() if a.sock is not None and a.sock.prepared]
    await asyncio.gather(*(ws.close(code=WSCloseCode.GOING_AWAY) for ws in socks), return_exceptions=True)


async def health(_request):
    pc = pcs.get("")
    return web.json_response({"pc": pc is not None and not pc.ws.closed}, headers=SECURITY)


async def unnamed(_request, response):
    response.headers["Server"] = "ClipTool"  # not which software in which version


def make_app():
    app = web.Application(client_max_size=1 << 16)
    app.on_startup.append(started)
    app.on_shutdown.append(stopping)
    app.on_response_prepare.append(unnamed)
    app.router.add_get("/agent/control", control)
    app.router.add_get("/agent/data/{id}", data)
    app.router.add_get("/pc/control", guest_control)
    app.router.add_get("/pc/data/{id}", guest_data)
    app.router.add_get("/health", health)
    app.router.add_route("*", "/{tail:.*}", proxy)
    return app


if __name__ == "__main__":
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(message)s")
    # aiohttp logs requests it cannot read with their address (which contains the token).
    logging.getLogger("aiohttp.server").setLevel(logging.CRITICAL)
    if len(KEY) < 32:
        log.warning("AGENT_KEY is shorter than 32 characters: the owner's PC cannot connect")
    if NEW_KEY or os.environ.get("SHOW_CODE") == "1":
        log.warning("Verbindungscode / connection code (ClipTool > Einstellungen > ClipTool aufs Handy > Eigener Server): "
                    "https://<Adresse dieses Servers>#%s", KEY)
    else:
        log.info("Verbindungscode: https://<Adresse dieses Servers>#<Inhalt von agent_key.txt> (SHOW_CODE=1 zeigt ihn hier)")
    # (Longer than the proxy in front keeps idle connections: it, not we, ends them.)
    web.run_app(make_app(), host="0.0.0.0", port=PORT, access_log=None, keepalive_timeout=150)
