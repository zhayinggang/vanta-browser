#!/usr/bin/env python3
"""Run the macOS or Windows profile privacy matrix with the real daemon and two visible custom browsers."""
import argparse
from collections import Counter
from contextlib import ExitStack, closing, contextmanager
from dataclasses import dataclass, replace
import hashlib
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import socket
import socketserver
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlencode, urlsplit
from uuid import uuid4

REPO = Path(__file__).resolve().parents[2]

SAMPLE = r"""
async function observe(source) {
  const data = navigator.userAgentData;
  const hints = data ? await data.getHighEntropyValues(
    ["architecture", "bitness", "fullVersionList", "platformVersion"]) : null;
  const response = await fetch("/headers?" + new URLSearchParams({source}), {cache: "no-store"});
  return {
    hints,
    headers: await response.json(),
    languages: navigator.languages,
    userAgent: navigator.userAgent,
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    offsets: [new Date("2026-01-10T12:00:00Z").getTimezoneOffset(),
              new Date("2026-07-10T12:00:00Z").getTimezoneOffset()],
    cores: navigator.hardwareConcurrency,
    memory: navigator.deviceMemory,
    screen: typeof window === "undefined" ? null :
      [screen.width, screen.height, screen.availWidth, screen.availHeight, devicePixelRatio],
    webdriver: navigator.webdriver ?? null,
  };
}
"""

DOCUMENT = r"""
const mode = new URL(location.href).searchParams.get("mode");
const marker = new URL(location.href).searchParams.get("marker");

function readDatabase() {
  return new Promise((resolve, reject) => {
    const open = indexedDB.open("profile-matrix", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("values");
    open.onerror = reject;
    open.onsuccess = () => {
      const db = open.result;
      const tx = db.transaction("values", mode === "write" ? "readwrite" : "readonly");
      const store = tx.objectStore("values");
      const req = mode === "write" ? store.put(marker, "marker") : store.get("marker");
      tx.oncomplete = () => { db.close(); resolve(mode === "write" ? marker : req.result ?? null); };
      tx.onerror = reject;
    };
  });
}

async function storage() {
  if (mode === "write") {
    document.cookie = "vanta-matrix=" + marker + "; Path=/; Max-Age=3600; SameSite=Strict";
    localStorage.setItem("vanta-matrix", marker);
    const cache = await caches.open("profile-matrix");
    await cache.put("/cache-storage", new Response(marker));
  }
  const item = await caches.match("/cache-storage");
  return {
    cookie: document.cookie.split("; ").find(value => value.startsWith("vanta-matrix=")) ?? null,
    local: localStorage.getItem("vanta-matrix"),
    indexedDB: await readDatabase(),
    cacheStorage: item ? await item.text() : null,
    httpCache: await (await fetch("/cacheable")).text(),
  };
}

function workerSample() {
  return new Promise((resolve, reject) => {
    const worker = new Worker("/worker");
    worker.onmessage = ({data}) => {
      worker.terminate();
      data.error ? reject(new Error(data.error)) : resolve(data);
    };
    worker.onerror = reject;
  });
}

function frameSample() {
  return new Promise((resolve, reject) => {
    const frame = document.createElement("iframe");
    const frameURL = new URL("/frame", location.href);
    frameURL.hostname = "localhost";
    function receive(event) {
      if (event.origin !== frameURL.origin || event.source !== frame.contentWindow) return;
      removeEventListener("message", receive);
      event.data.error ? reject(new Error(event.data.error)) : resolve(event.data);
    }
    addEventListener("message", receive);
    frame.src = frameURL;
    document.body.append(frame);
  });
}

async function mediaPermissions() {
  const devices = await navigator.mediaDevices.enumerateDevices();
  const permissions = {};
  for (const name of ["camera", "microphone", "local-fonts", "geolocation"]) {
    permissions[name] = (await navigator.permissions.query({name})).state;
  }
  return {
    permissions,
    exposedInput: devices.some(device => device.kind !== "audiooutput" && !!device.label),
  };
}

async function ice() {
  const endpoints = await (await fetch("/rtc?" + new URLSearchParams({mode, marker}))).json();
  const iceServers = [
    {urls: "stun:127.0.0.1:" + endpoints.stun},
    {urls: "turn:127.0.0.1:" + endpoints.turn + "?transport=udp", username: "probe", credential: "probe"},
    {urls: "turn:127.0.0.1:" + endpoints.tcp + "?transport=tcp", username: "probe", credential: "probe"},
  ];
  if (endpoints.tunnel) iceServers.push({
    urls: "turn:" + endpoints.tunnel + "?transport=tcp", username: "probe", credential: "probe"
  });
  const pc = new RTCPeerConnection({iceServers});
  const types = [];
  const errors = [];
  pc.onicecandidateerror = event => errors.push(event.errorCode);
  const gathered = new Promise(resolve => {
    pc.onicecandidate = ({candidate}) => {
      if (!candidate) resolve(true);
      else types.push(candidate.type);
    };
    // These endpoints record only ingress and deliberately never respond.
    setTimeout(() => resolve(false), 3200);
  });
  try {
    pc.createDataChannel("profile-matrix");
    await pc.setLocalDescription(await pc.createOffer());
    return {complete: await gathered, types, errors};
  } finally {
    pc.close();
  }
}

async function run() {
  const result = {};
  result.storage = await storage();
  [result.main, result.worker, result.frame, result.media, result.ice] =
    await Promise.all([observe("main"), workerSample(), frameSample(), mediaPermissions(), ice()]);
  return result;
}
async function report() {
  let result;
  try { result = await run(); }
  catch (error) { result = {error: error.name}; }
  await fetch("/result" + location.search, {method: "POST", body: JSON.stringify(result)});
}
report();
"""

DENIED_WORKER = r"""
const worker = new Worker("/worker");
worker.onmessage = ({data}) => fetch("/result" + location.search, {
  method: "POST", body: JSON.stringify(data),
});
"""

REDIRECT_PAGE = r"""
const worker = new Worker("/redirecting-worker");
worker.onmessage = ({data}) => fetch("/result" + location.search, {
  method: "POST", body: JSON.stringify(data),
});
"""

REDIRECT_WORKER = r"""
Promise.all([fetch("/worker-redirect?target=self"),
             fetch("/worker-redirect?target=cross", {mode: "no-cors"})]).then(
  () => postMessage({finished: true}), error => postMessage({error: error.name}));
"""

CSS_FONT_SAMPLE = r"""
async function cssFontSample() {
  const sources = {
    helvetica: 'local("Helvetica Bold")',
    helveticaAlias: 'local("Helvetica-Bold")',
    menlo: 'local("Menlo Regular")',
    menloAlias: 'local("Menlo-Regular")',
    fallback: 'local("Menlo-Regular"), local("Helvetica-Bold")',
    missing: 'local("Vanta Matrix Missing Font 73FC")',
  };
  const rules = typeof document === "undefined" ? null : document.createElement("style");
  if (rules) {
    rules.textContent = Object.entries(sources).map(([name, src]) =>
      `@font-face { font-family: vanta-matrix-${name}; src: ${src}; }`).join("\n");
    document.head.append(rules);
  }
  try {
    const results = await Promise.all(Object.entries(sources).map(async ([name, source]) => {
      const family = "vanta-matrix-" + name;
      try {
        const face = rules ? (await document.fonts.load("16px " + family))[0]
                           : await new FontFace(family, source).load();
        return [name, face?.status === "loaded"];
      } catch (error) {
        if (error.name !== "NetworkError") throw error;
        return [name, false];
      }
    }));
    return Object.fromEntries(results);
  } finally {
    rules?.remove();
  }
}
"""

FONT_PROBE = CSS_FONT_SAMPLE + r"""
function fontWorker() {
  return new Promise((resolve, reject) => {
    const worker = new Worker("/font-worker");
    worker.onmessage = ({data}) => {
      worker.terminate();
      resolve(data);
    };
    worker.onerror = reject;
  });
}

function fontFrame() {
  return new Promise(resolve => {
    const frame = document.createElement("iframe");
    const url = new URL("/font-frame", location.href);
    url.hostname = "localhost";
    function receive(event) {
      if (event.origin !== url.origin || event.source !== frame.contentWindow) return;
      removeEventListener("message", receive);
      frame.remove();
      resolve(event.data);
    }
    addEventListener("message", receive);
    frame.src = url;
    document.body.append(frame);
  });
}

async function report() {
  const allowed = new URL(location.href).searchParams.get("family");
  let permission;
  let result;
  try {
    permission = (await navigator.permissions.query({name: "local-fonts"})).state;
    let localAccess;
    try {
      const fonts = await window.queryLocalFonts();
      localAccess = {count: fonts.length, different: fonts.some(font => font.family !== allowed)};
    } catch (error) {
      localAccess = {error: error.name};
    }
    const [main, frame, worker] = await Promise.all([cssFontSample(), fontFrame(), fontWorker()]);
    result = {permission, localAccess, document: main, frame, worker};
  } catch (error) {
    result = {permission, error: error.name, reason: error.message};
  }
  await fetch("/result" + location.search, {method: "POST", body: JSON.stringify(result)});
}
addEventListener("load", report, {once: true});
"""


@dataclass(frozen=True)
class Configuration:
    marker: str
    languages: tuple[str, ...]
    timezone: str
    offsets: tuple[int, int]
    webrtc_policy: str
    product_version: str


PROFILES = (
    Configuration("alpha", ("fr-CA", "es"), "America/Toronto", (300, 240), "default", "1.2.0"),
    Configuration("beta", ("ja-JP", "de"), "Asia/Tokyo", (-540, -540), "proxy_only", "2.1.0"),
)
HEADER_NAMES = (
    "user-agent", "accept-language", "sec-ch-ua", "sec-ch-ua-platform",
    "sec-ch-ua-mobile", "sec-ch-ua-arch", "sec-ch-ua-bitness",
    "sec-ch-ua-full-version-list", "sec-ch-ua-platform-version", "cookie",
)


@contextmanager
def running_server(server):
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        worker.join()


class ProbeServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), ProbeHandler)
        self.origin = f"http://127.0.0.1:{self.server_port}"
        self.received = threading.Condition()
        self.results = {}
        self.requests = []
        self.cache_hits = 0
        self.endpoints = {}

    def wait(self, key):
        with self.received:
            if not self.received.wait_for(lambda: key in self.results, timeout=30):
                raise RuntimeError(f"no page result for {key}")
            return self.results.pop(key)


class ProbeHandler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, content, mime="text/plain; charset=utf-8", max_age=0, hints=False, policy=None):
        data = content.encode()
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", f"public, max-age={max_age}" if max_age else "no-store")
        if hints:
            self.send_header("Accept-CH", "Sec-CH-UA-Arch, Sec-CH-UA-Bitness, "
                             "Sec-CH-UA-Full-Version-List, Sec-CH-UA-Platform-Version")
        if policy:
            self.send_header("Permissions-Policy", policy)
        self.end_headers()
        self.wfile.write(data)

    def fields(self):
        return {name: self.headers.get(name) for name in HEADER_NAMES}

    def do_GET(self):
        url = urlsplit(self.path)
        query = parse_qs(url.query)
        if url.path == "/probe":
            self.record(url.path)
            self.send(f"<!doctype html><html><body><script>{SAMPLE}{DOCUMENT}</script></body></html>",
                      "text/html; charset=utf-8", hints=True)
        elif url.path == "/frame":
            self.record(url.path)
            function = ("observe('frame').then(result => parent.postMessage(result, "
                        + json.dumps(self.server.origin)
                        + "), error => parent.postMessage({error: error.name}, "
                        + json.dumps(self.server.origin) + "));")
            self.send(f"<!doctype html><script>{SAMPLE}{function}</script>", "text/html", hints=True)
        elif url.path == "/worker":
            self.record(url.path)
            self.send(SAMPLE + """
                observe("worker").then(result => postMessage(result),
                  error => postMessage({error: error.name}));
                """, "text/javascript", hints=True)
        elif url.path == "/deny-worker-hints":
            deny = ", ".join(name.removeprefix("sec-") + "=()"
                             for name in HEADER_NAMES if name.startswith("sec-ch-"))
            self.send(f"<!doctype html><script>{DENIED_WORKER}</script>", "text/html", policy=deny)
        elif url.path == "/worker-redirect-page":
            self.send(f"<!doctype html><script>{REDIRECT_PAGE}</script>", "text/html", hints=True,
                      policy="ch-ua-arch=*")
        elif url.path == "/redirecting-worker":
            self.send(REDIRECT_WORKER, "text/javascript", policy="ch-ua-arch=*")
        elif url.path == "/worker-redirect":
            target, = query["target"]
            self.record(url.path + "/" + target)
            host = "localhost" if target == "cross" else "127.0.0.1"
            self.send_response(302)
            self.send_header("Location", f"http://{host}:{self.server.server_port}/worker-landing/{target}")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
        elif url.path in ("/worker-landing/self", "/worker-landing/cross"):
            self.record(url.path)
            self.send("ok")
        elif url.path == "/font-probe":
            self.record(url.path)
            self.send(f"<!doctype html><script>{FONT_PROBE}</script>", "text/html")
        elif url.path == "/font-frame":
            origin = json.dumps(self.server.origin)
            report = (f"const send = value => parent.postMessage(value, {origin});"
                      "cssFontSample().then(send, error => send({error: error.name}));")
            self.send(f"<!doctype html><script>{CSS_FONT_SAMPLE}{report}</script>", "text/html")
        elif url.path == "/font-worker":
            report = ("cssFontSample().then(value => postMessage(value), "
                      "error => postMessage({error: error.name}));")
            self.send(CSS_FONT_SAMPLE + report, "text/javascript")
        elif url.path == "/headers":
            self.send(json.dumps(self.fields()), "application/json", hints=True)
        elif url.path == "/rtc":
            endpoints = self.server.endpoints[(query["marker"][0], query["mode"][0])]
            self.send(json.dumps(endpoints), "application/json")
        elif url.path == "/cacheable":
            with self.server.received:
                self.server.cache_hits += 1
                number = self.server.cache_hits
            self.send(str(number), max_age=3600)
        else:
            self.send_error(404)

    def do_POST(self):
        url = urlsplit(self.path)
        if url.path != "/result":
            self.send_error(404)
            return
        size = int(self.headers["Content-Length"])
        if not 0 < size <= 24576:
            self.send_error(400)
            return
        query = parse_qs(url.query)
        key = (query["marker"][0], query["mode"][0])
        payload = json.loads(self.rfile.read(size))
        with self.server.received:
            self.server.results[key] = payload
            self.server.received.notify_all()
        self.send("ok")

    def record(self, path):
        with self.server.received:
            self.server.requests.append((path, self.fields()))


class UdpIngress(socketserver.BaseRequestHandler):
    def handle(self):
        with self.server.lock:
            self.server.packets += 1


class IceListener(socketserver.UDPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), UdpIngress)
        self.lock = threading.Lock()
        self.packets = 0

    @property
    def port(self):
        return self.server_address[1]


class TcpIngress(socketserver.BaseRequestHandler):
    def handle(self):
        self.server.connections.set()


class TcpListener(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), TcpIngress)
        self.connections = threading.Event()

    @property
    def port(self):
        return self.server_address[1]


class ProxyProbe(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_CONNECT(self):
        tunnel = self.server.tunnels.get(self.path)
        if tunnel is None:
            self.reject()
            return
        connected, observed = tunnel
        connected.set()
        self.send_response_only(200, "Connection Established")
        self.end_headers()
        self.connection.settimeout(2)
        try:
            # Confirm a TURN Allocate request, not just a successful CONNECT.
            header = self.rfile.read(20)
            if len(header) == 20 and header[:2] == b"\x00\x03" and header[4:8] == b"\x21\x12\xa4\x42":
                observed.set()
        except (ConnectionError, TimeoutError):
            pass

    def do_GET(self):
        self.reject()

    def reject(self):
        try:
            self.send_response_only(502)
            self.send_header("Content-Length", "0")
            self.end_headers()
        except BrokenPipeError:
            pass


def mac(key, payload):
    return hmac.new(key, payload.encode(), hashlib.sha256).hexdigest()


def daemon_channel(root):
    if hasattr(socket, "AF_UNIX"):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(14)
        sock.connect(str(root / "daemon.sock"))
        return sock
    # The daemon derives its SID-protected pipe name from the raw IPC dir string.
    digest = hashlib.sha256(str(root).encode()).hexdigest()[:24]
    return open(rf"\\.\pipe\vanta-{digest}", "r+b", buffering=0)


def daemon_rpc(root, method, **fields):
    key = (root / "daemon.key").read_bytes()
    nonce = secrets.token_hex(32)
    with closing(daemon_channel(root)) as channel:
        wire = channel.makefile("rwb") if hasattr(channel, "makefile") else channel
        def send(obj):
            wire.write(json.dumps(obj).encode() + b"\n")
            wire.flush()
        send({"hello": 1, "mutual": 1, "nonce": nonce})
        hello = json.loads(wire.readline(4096))
        require(hmac.compare_digest(hello["proof"], mac(key, "vanta-daemon-v1:" + nonce)),
                "invalid daemon proof")
        challenge = hello["challenge"]
        require(bool(re.fullmatch(r"[0-9a-f]{32}", challenge)), "invalid daemon challenge")
        send({"id": nonce, "request": {"method": method, **fields},
              "clientProof": mac(key, f"vanta-client-v1:{nonce}:{challenge}")})
        reply = json.loads(wire.readline(65536))
        require(reply.pop("id") == nonce, "invalid daemon response ID")
        return reply


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def wait_daemon(root, process):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        require(process.poll() is None, "daemon exited before accepting IPC")
        try:
            if daemon_rpc(root, "state")["ok"]:
                return
        except (FileNotFoundError, ConnectionRefusedError):
            time.sleep(0.05)
    raise RuntimeError("daemon IPC startup timed out")


def runtime(config, proxy):
    platform = "Windows" if sys.platform == "win32" else "macOS"
    return {
        "proxy": proxy if config.webrtc_policy != "default" else None,
        "fingerprint": {
            "schema_version": 1,
            "languages": config.languages,
            "timezone": config.timezone,
            "webrtc_policy": config.webrtc_policy,
            "user_agent": {"platform": platform, "chromium_major": 159,
                           "product_version": config.product_version},
        },
    }


def check_language(headers, config):
    wire = [part.split(";")[0].strip().casefold() for part in headers["accept-language"].split(",")]
    expected = [tag.casefold() for tag in config.languages]
    require(wire[0] == expected[0] and [tag for tag in wire if tag in expected] == expected,
            f"{config.marker}: Accept-Language disagrees with the profile")


BRAND = re.compile(r'\s*("(?:[^"\\]|\\.)*");v=("(?:[^"\\]|\\.)*")\s*(?:,|$)')


def brands(value, field):
    matches = list(BRAND.finditer(value or ""))
    require(matches and "".join(m.group() for m in matches) == value,
            f"{field}: {'missing' if value is None else 'unparseable'} UA brand header")
    return [{"brand": json.loads(m[1]), "version": json.loads(m[2])} for m in matches]


def check_headers(headers, observed, config, source, detailed=False):
    check_language(headers, config)
    require(headers["user-agent"] == observed["userAgent"], f"{config.marker}: UA header mismatch")
    hints = observed["hints"]
    platform = "Windows" if sys.platform == "win32" else "macOS"
    require(hints and hints["platform"] == platform, f"native {platform} Client Hints missing")
    require(brands(headers["sec-ch-ua"], source) == hints["brands"], "UA brand header mismatch")
    require(headers["sec-ch-ua-platform"] == json.dumps(platform), "UA platform header mismatch")
    require(headers["sec-ch-ua-mobile"] == ("?1" if hints["mobile"] else "?0"),
            "UA mobile header mismatch")
    if detailed:
        require(brands(headers["sec-ch-ua-full-version-list"], source + "/full-version") == hints["fullVersionList"],
                "UA full version header mismatch")
        for header, key in (("arch", "architecture"), ("bitness", "bitness"),
                            ("platform-version", "platformVersion")):
            require(headers["sec-ch-ua-" + header] == json.dumps(hints[key]),
                    f"UA {header} header mismatch")


def check_observations(result, config):
    require("error" not in result, f"{config.marker}: probe page error ({result.get('error')})")
    main = result["main"]
    require(main["userAgent"].endswith(" Vanta/" + config.product_version)
            and re.search(r"\bChrome/159\.", main["userAgent"]),
            f"{config.marker}: incorrect Vanta identity or Chromium engine version")
    for brands, expected in (("brands", config.product_version.split('.')[0]),
                             ("fullVersionList", config.product_version)):
        require({"brand": "Vanta", "version": expected} in main["hints"][brands],
                f"{config.marker}: Vanta identity missing from Client Hints")
    for context in ("main", "frame", "worker"):
        observed = result[context]
        require(observed["languages"] == list(config.languages), f"{config.marker}: {context} languages")
        require(observed["timezone"] == config.timezone, f"{config.marker}: {context} time zone")
        require(observed["offsets"] == list(config.offsets), f"{config.marker}: {context} DST offsets")
        for field in ("userAgent", "hints", "cores", "memory"):
            require(observed[field] == main[field], f"{config.marker}: inconsistent {context} {field}")
        if context != "worker":
            require(observed["webdriver"] is False, "interactive profile signaled automation")
            require(observed["screen"] == main["screen"] and all(n > 0 for n in observed["screen"]),
                    "screen parameters disagree between documents")
        # High-entropy request headers require origin opt-in and delegation to
        # cross-site frames. Test the default low-entropy set on that frame.
        check_headers(observed["headers"], observed, config, context, detailed=context != "frame")
    permissions = result["media"]["permissions"]
    require(not result["media"]["exposedInput"] and all(v != "granted" for v in permissions.values()),
            "profile inherited permission or exposed an input label without consent")


def navigate(browser, profile, url):
    subprocess.run([browser, f"--user-data-dir={profile}", url],
                   check=True, timeout=10, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def browse(browser, profile, server, config, mode, endpoints):
    key = config.marker, mode
    server.endpoints[key] = endpoints
    query = f"marker={config.marker}&mode={mode}"
    offset = len(server.requests)
    navigate(browser, profile, f"{server.origin}/probe?{query}")
    result = server.wait(key)
    check_observations(result, config)
    with server.received:
        for path in ("/probe", "/frame", "/worker"):
            headers = [fields for actual, fields in server.requests[offset:] if actual == path]
            require(len(headers) == 1, f"{config.marker}: expected one real {path} request")
            check_headers(headers[0], result["main"], config, path, detailed=path == "/worker")
    cookie = result["storage"]["cookie"]
    for context in ("main", "worker"):
        cookies = (result[context]["headers"]["cookie"] or "").split("; ")
        require(next((item for item in cookies if item.startswith("vanta-matrix=")), None) == cookie,
                f"{config.marker}: {context} HTTP cookie disagrees with the profile")
    return result


def check_worker_policy(browser, profile, server):
    offset = len(server.requests)
    navigate(browser, profile, f"{server.origin}/deny-worker-hints?marker=alpha&mode=policy")
    observed = server.wait(("alpha", "policy"))
    require("headers" in observed, "permission-policy page did not read a Worker response")
    with server.received:
        requests = [fields for path, fields in server.requests[offset:] if path == "/worker"]
    require(len(requests) == 1, "permission-policy page did not load a Worker script")
    for headers in [requests[0], observed["headers"]]:
        require(all(value is None for name, value in headers.items() if name.startswith("sec-ch-ua")),
                "Worker request ignored a Client Hints Permissions-Policy denial")


def check_worker_redirect(browser, profile, server):
    offset = len(server.requests)
    navigate(browser, profile, f"{server.origin}/worker-redirect-page?marker=alpha&mode=redirect")
    observed = server.wait(("alpha", "redirect"))
    require(observed.get("finished"), f"Worker redirects did not finish ({observed.get('error')})")
    with server.received:
        requests = dict(server.requests[offset:])
    for target in ("self", "cross"):
        require(requests[f"/worker-redirect/{target}"]["sec-ch-ua-arch"] is not None,
                "Worker omitted opted-in architecture on the original request")
    require(requests["/worker-landing/self"]["sec-ch-ua-arch"] ==
            requests["/worker-redirect/self"]["sec-ch-ua-arch"],
            "same-origin Worker redirect lost the origin's opted-in UA hint")
    require(requests["/worker-landing/cross"]["sec-ch-ua-arch"] is None,
            "cross-origin Worker redirect leaked the first origin's opted-in UA hint")


def grant_fixture_font_access(profile, origin):
    # The fixture emulates a remembered site grant in this disposable profile.
    # Other origins and the user's Chromium preferences are unaffected.
    path = profile / "Default/Preferences"
    prefs = json.loads(path.read_text())
    site_permissions = prefs.setdefault("profile", {}).setdefault("content_settings", {}).setdefault("exceptions", {})
    site_permissions.setdefault("local_fonts", {})[origin + ",*"] = {"setting": 1}
    path.write_text(json.dumps(prefs))


def check_css_fonts(fonts, families, marker):
    helvetica = families is None or "Helvetica" in families
    menlo = families is None or "Menlo" in families
    expected = {"helvetica": helvetica, "helveticaAlias": helvetica, "menlo": menlo,
                "menloAlias": menlo, "fallback": helvetica or menlo, "missing": False}
    for context in ("document", "frame", "worker"):
        observed = fonts[context]
        require(observed == expected, f"{marker}: CSS local() policy in {context} "
                f"(expected {expected}, observed {observed})")


def media_salt(profile, origin):
    path = profile / "Default/MediaDeviceSalts"
    require(path.is_file(), "no native media salt database")
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        row = db.execute("SELECT salt FROM media_device_salts WHERE storage_key LIKE ?",
                         (origin + "%",)).fetchone()
    require(row and row[0], "no native media salt for the loopback storage key")
    return row[0]


def check_write(result, config):
    marker = config.marker
    require(result["cookie"] == f"vanta-matrix={marker}", "cookie write failed")
    for key in ("local", "indexedDB", "cacheStorage"):
        require(result[key] == marker, f"{key} write failed")


def verify_privacy_matrix(browser, daemon):
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(
            prefix="vt402-", dir=None if sys.platform == "win32" else "/tmp"))) / "ipc"
        server = stack.enter_context(running_server(ProbeServer()))
        proxy = stack.enter_context(running_server(ThreadingHTTPServer(("127.0.0.1", 0), ProxyProbe)))
        proxy.tunnels = {}
        env = dict(os.environ, VANTA_IPC_DIR=str(root), VANTA_BROWSER_MODE="custom", VANTA_BROWSER_BIN=str(browser))
        if sys.platform == "win32":
            # Windows cannot wrap the kernel in a shell launcher (the bootstrap
            # hello must carry the direct child pid), so the daemon hook injects
            # the same fixture extension the macOS launcher path provides,
            # without a debug port that would flip navigator.webdriver.
            fixture = root.parent / "fixture-extension"
            fixture.mkdir(exist_ok=True)
            (fixture / "manifest.json").write_text(json.dumps({
                "manifest_version": 3, "name": "Vanta matrix fixture", "version": "1.0.0"}))
            env["VANTA_TEST_BROWSER_ARGS"] = json.dumps([f"--load-extension={fixture}"])
        process = subprocess.Popen([daemon, "--parent-stdio"], env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        ids = [str(uuid4()) for _ in PROFILES]
        saved = []
        try:
            wait_daemon(root, process)
            address = {"scheme": "http", "host": "127.0.0.1", "port": proxy.server_port}
            paths, processes = [], []
            for config, profile_id in zip(PROFILES, ids):
                reply = daemon_rpc(root, "setProfileRuntime", profileId=profile_id, input=runtime(config, address))
                require(reply == {"ok": True, "state": {"account": None, "profiles": [], "sync": None}},
                        f"{config.marker}: runtime save failed or echoed configuration")
                saved.append(profile_id)
                started = daemon_rpc(root, "startProfile", profileId=profile_id)
                require(started["ok"] and started["process"]["status"] == "running",
                        f"{config.marker}: custom kernel did not acknowledge the versioned profile")
                # Windows: the daemon forwards VANTA_IPC_DIR verbatim and Chromium
                # matches the --user-data-dir string literally, so resolve() (which
                # expands the 8.3 temp path) would break second-instance handoff.
                # macOS: resolve() mirrors the daemon's canonicalize behind /tmp.
                path = root / "local-profiles" / profile_id
                paths.append(path if sys.platform == "win32" else path.resolve())
                processes.append(started["process"])
            require(len(set(paths)) == 2 and processes[0]["pid"] != processes[1]["pid"],
                    "profiles share a directory or process")

            def probe(index, mode, overrides=None):
                config = overrides or PROFILES[index]
                with ExitStack() as listeners:
                    stun = listeners.enter_context(running_server(IceListener()))
                    turn = listeners.enter_context(running_server(IceListener()))
                    tcp = listeners.enter_context(running_server(TcpListener()))
                    endpoints = {"stun": stun.port, "turn": turn.port, "tcp": tcp.port}
                    connected = threading.Event()
                    proxied = threading.Event()
                    if config.webrtc_policy != "default":
                        name = f"turn-matrix-{secrets.token_hex(6)}.invalid:{tcp.port}"
                        endpoints["tunnel"] = name
                        proxy.tunnels[name] = connected, proxied
                    result = browse(browser, paths[index], server, config, mode, endpoints)
                    direct = (bool(stun.packets), bool(turn.packets), tcp.connections.is_set())
                return result, direct, (connected.is_set(), proxied.is_set())

            first, positive, tunneled = probe(0, "write")
            require(all(positive) and not any(tunneled),
                    "missing direct positive control for STUN UDP, TURN UDP or TURN TCP")
            check_write(first["storage"], PROFILES[0])
            second, restricted, tunneled = probe(1, "read")
            require(not any(restricted) and not second["ice"]["types"],
                    "proxy_only attempted a direct route or emitted candidates in the loopback check")
            require(all(tunneled), "proxy_only TCP TURN did not complete the local proxy probe "
                    f"(CONNECT={tunneled[0]}, payload={tunneled[1]}, ICE errors={second['ice']['errors']})")
            for key in ("cookie", "local", "indexedDB", "cacheStorage"):
                require(second["storage"][key] is None, f"cross-profile leak in {key}")
            require(first["storage"]["httpCache"] != second["storage"]["httpCache"],
                    "second profile reused the first profile's HTTP cache")
            written, _, _ = probe(1, "write")
            check_write(written["storage"], PROFILES[1])
            repeat, _, _ = probe(0, "read")
            check_write(repeat["storage"], PROFILES[0])
            require(first["storage"]["httpCache"] == repeat["storage"]["httpCache"]
                    and second["storage"]["httpCache"] == written["storage"]["httpCache"]
                    and server.cache_hits == 2, "missing HTTP cache reuse within each profile")
            check_worker_policy(browser, paths[0], server)
            check_worker_redirect(browser, paths[0], server)

            updated = replace(PROFILES[1], languages=("fr-FR", "en"), timezone="Europe/Paris",
                              offsets=(-60, -120), webrtc_policy="disabled", product_version="3.2.1")
            invalid = runtime(updated, address)
            invalid["fingerprint"]["schema_version"] = 2
            require(daemon_rpc(root, "setProfileRuntime", profileId=ids[1], input=invalid)
                    == {"ok": False, "error": "invalid_argument"}, "unsupported runtime was saved")
            require(daemon_rpc(root, "setProfileRuntime", profileId=ids[1], input=runtime(updated, address))["ok"],
                    "replacement runtime was not saved")
            existing = daemon_rpc(root, "startProfile", profileId=ids[1])
            require(existing["ok"] and existing["process"] == processes[1], "runtime save restarted a live profile")
            observed, _, _ = probe(1, "read")
            check_write(observed["storage"], PROFILES[1])
            require(daemon_rpc(root, "stopProfile", profileId=ids[1])["ok"], "profile stops before reconfiguration")
            relaunched = daemon_rpc(root, "startProfile", profileId=ids[1])
            require(relaunched["ok"] and relaunched["process"]["generation"] != processes[1]["generation"],
                    "profile did not start a new generation")
            observed, routes, tunneled = probe(1, "read", updated)
            require(not any(routes) and not any(tunneled) and not observed["ice"]["types"],
                    "disabled allowed ICE candidates, direct transport or proxy tunnelling")
            check_write(observed["storage"], PROFILES[1])

            for profile_id in ids:
                stopped = daemon_rpc(root, "stopProfile", profileId=profile_id)
                require(stopped["ok"] and stopped["process"]["status"] == "stopped", "stopProfile failed")
            require(media_salt(paths[0], server.origin) != media_salt(paths[1], server.origin),
                    "native media pseudonym salts were shared")

            # Use the same directories and confirm the native positive control
            # before applying the two different policies and the deny-all case.
            for index, config, families in [(0, PROFILES[0], None),
                                            (0, PROFILES[0], ["Helvetica"]),
                                            (1, updated, ["Menlo"]),
                                            (1, updated, [])]:
                if families is not None:
                    grant_fixture_font_access(paths[index], server.origin)
                settings = runtime(config, address)
                settings["fingerprint"]["font_families"] = families
                configured = daemon_rpc(root, "setProfileRuntime", profileId=ids[index], input=settings)
                require(configured["ok"], "failed to save Local Font Access allowlist")
                launched = daemon_rpc(root, "startProfile", profileId=ids[index])
                require(launched["ok"], "failed to launch Local Font Access probe")
                query = urlencode({"marker": config.marker, "mode": "fonts",
                                   "family": families[0] if families else ""})
                offset = len(server.requests)
                navigate(browser, paths[index], f"{server.origin}/font-probe?{query}")
                try:
                    fonts = server.wait((config.marker, "fonts"))
                except RuntimeError as error:
                    with server.received:
                        loaded = any(path == "/font-probe" for path, _ in server.requests[offset:])
                    raise RuntimeError(f"{error} (font probe document requested: {loaded})") from error
                permission = "prompt" if families is None else "granted"
                require(fonts.get("permission") == permission and not fonts.get("error"),
                        f"{config.marker}: font probe permission={fonts.get('permission')}, "
                        f"error={fonts.get('error')}, reason={fonts.get('reason')}")
                local = fonts["localAccess"]
                if families is None:
                    require(local == {"error": "SecurityError"},
                            f"{config.marker}: Local Font Access without permission or activation")
                else:
                    require("count" in local and bool(local["count"]) == bool(families)
                            and not local["different"],
                            f"{config.marker}: Local Font Access did not enforce the allowlist")
                check_css_fonts(fonts, families, config.marker)
                require(daemon_rpc(root, "stopProfile", profileId=ids[index])["ok"],
                        "failed to stop Local Font Access probe")
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=12)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            for profile_id in saved:
                subprocess.run([daemon, "clear-runtime", profile_id], env=env, check=True, timeout=10,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    print("Two real custom profiles passed locale, UA and Worker Client Hints, Local Font Access and "
          "CSS local(), storage, media salts, both WebRTC policies and settings-on-restart checks.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    browser = os.environ.get("VANTA_BROWSER_BIN") or None
    parser.add_argument("--browser", type=Path, default=browser, required=browser is None,
                        help="custom Chromium executable (or set VANTA_BROWSER_BIN)")
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or
                        REPO / ("desktop/daemon/target/debug/vanta-daemon"
                                + (".exe" if sys.platform == "win32" else "")))
    args = parser.parse_args()
    if sys.platform not in ("darwin", "win32"):
        parser.error("run this profile matrix in a macOS or Windows GUI session")
    for path in (args.browser, args.daemon):
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f"expected an executable at {path}")
    try:
        verify_privacy_matrix(args.browser.resolve(), args.daemon.resolve())
    except (RuntimeError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"Profile matrix failed: {exc}\n")


if __name__ == "__main__":
    main()
