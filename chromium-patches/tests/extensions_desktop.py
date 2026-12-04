#!/usr/bin/env python3
"""Run a local MV3 capability matrix against the prebuilt Vanta desktop Chromium.

The controlled fixtures exercise the extension APIs against loopback only. A
separate, signed fixture uses the native off-store installation confirmation.
Use --interactive in a macOS or Windows GUI session to drive that confirmation
and update.

Windows injects the load arguments through the Daemon's Custom-mode
VANTA_TEST_BROWSER_ARGS hook: a .cmd wrapper cannot stand in for the POSIX
launcher because the bootstrap hello must carry the direct child's pid. The
Daemon appends one argument list to every profile it starts, so the shared
fixture and the extracted private package are loaded by path, while each
profile's staged copies stay under per-profile assertions.
"""

import argparse
import base64
from contextlib import ExitStack
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import shlex
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4
import zipfile

from profile_matrix import daemon_rpc, require, wait_daemon


REPO = Path(__file__).resolve().parents[2]
WINDOWS = sys.platform == "win32"
EXE = ".exe" if WINDOWS else ""
BROWSER_SOURCE = Path(os.environ.get("CHROMIUM_SRC") or (
    "C:/vanta-build/src" if WINDOWS else REPO / "vanta-chromium-build/chromium/src")).expanduser()
BINARY = BROWSER_SOURCE / (
    "out/vanta-windows-x64/chrome.exe" if WINDOWS
    else "out/vanta-macos-arm64/Chromium.app/Contents/MacOS/Chromium"
)
DAEMON = REPO / "desktop/daemon/target/debug" / ("vanta-daemon" + EXE)
HTTP = build_opener(ProxyHandler({}))
STORE_HOST = "chromewebstore.google.com"
EXTENSIONS = "chrome://extensions/"
NATIVE_TAB = "T-404: Native CRX test"
MANAGER = "document.querySelector('extensions-manager')?.shadowRoot"
TOOLBAR = f"{MANAGER}?.querySelector('extensions-toolbar')?.shadowRoot"
ITEMS = """chrome.developerPrivate.getExtensionsInfo(
  {includeDisabled: true, includeTerminated: true}
).then(items => items.map(({id, version, state}) => ({id, version, state})))"""

# Node's standard WebSocket client is used for Chromium's loopback DevTools
# transport. Each bridge is bound to one debugger target in a temporary profile.
CDP_BRIDGE = """
import {createInterface} from 'node:readline';
const ws = new WebSocket(process.argv[1]);
const deadline = setTimeout(() => process.exit(2), 10000);
await new Promise((resolve, reject) => {
  ws.addEventListener('open', resolve, {once: true});
  ws.addEventListener('error', reject, {once: true});
});
clearTimeout(deadline);
console.log('ready');
let id = 0;
for await (const line of createInterface({input: process.stdin, terminal: false})) {
  const request = {...JSON.parse(line), id: ++id};
  const reply = await new Promise(resolve => {
    function receive(e) {
      const message = JSON.parse(e.data);
      if (message.id === request.id) finish(message);
    }
    function finish(message) {
      clearTimeout(timer);
      ws.removeEventListener('message', receive);
      resolve(message);
    }
    const timer = setTimeout(() => finish({error: {message: 'CDP timeout'}}), 12000);
    ws.addEventListener('message', receive);
    ws.send(JSON.stringify(request));
  });
  console.log(JSON.stringify(reply));
}
ws.close();
"""

WORKER = """
chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (message.target !== 'worker') return;
  (async () => {
    if (message.marker !== null) {
      await chrome.storage.local.set({marker: message.marker});
      await chrome.cookies.set({url: message.url, name: __COOKIE__, value: message.marker});
    }
    if (!await chrome.offscreen.hasDocument()) {
      await chrome.offscreen.createDocument({
        url: 'offscreen.html', reasons: ['DOM_PARSER'], justification: 'Local MV3 capability check'
      });
    }
    const parsed = await chrome.runtime.sendMessage({target: 'offscreen'});
    const {marker} = await chrome.storage.local.get('marker');
    const cookie = await chrome.cookies.get({url: message.url, name: __COOKIE__});
    return {worker: self instanceof ServiceWorkerGlobalScope, parsed, marker: marker ?? null,
            cookie: cookie?.value ?? null, version: chrome.runtime.getManifest().version};
  })().then(reply, error => reply({error: String(error)}));
  return true;
});
"""

OFFSCREEN = """
chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (message.target === 'offscreen') {
    const doc = new DOMParser().parseFromString('<strong>offscreen-ok</strong>', 'text/html');
    reply(doc.querySelector('strong').textContent);
  }
});
"""


def wait_for(operation, description, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = operation()
        if value:
            return value
        time.sleep(0.15)
    raise RuntimeError(description)


class Cdp:
    def __init__(self, websocket):
        url = urlsplit(websocket)
        require(url.scheme == "ws" and url.hostname == "127.0.0.1", "non-local debugger address")
        self.process = subprocess.Popen(
            ["node", "--input-type=module", "-e", CDP_BRIDGE, websocket],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
        )
        if self.process.stdout.readline().strip() != "ready":
            self.close()
            raise RuntimeError("could not attach to the temporary browser debugger")

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
        self.process.wait(timeout=5)
        self.process.stdin.close()
        self.process.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def call(self, method, **params):
        self.process.stdin.write(json.dumps({"method": method, "params": params}) + "\n")
        self.process.stdin.flush()
        raw = self.process.stdout.readline()
        require(raw, f"{method}: debugger connection closed")
        reply = json.loads(raw)
        require("error" not in reply, f"{method}: {reply.get('error')}")
        return reply["result"]

    def read(self, expression, gesture=False):
        data = self.call(
            "Runtime.evaluate", expression=expression, returnByValue=True,
            awaitPromise=True, userGesture=gesture,
        )
        require("exceptionDetails" not in data,
                data.get("result", {}).get("description", "Chrome evaluation failed"))
        return data["result"].get("value")

    def click(self, selector):
        x, y = self.read(f"""(() => {{
          const element = {selector};
          element.scrollIntoView({{block:'center'}});
          const {{left, top, width, height}} = element.getBoundingClientRect();
          if (!width || !height) throw Error('extension control is hidden');
          return [left + width / 2, top + height / 2];
        }})()""")
        for event in ("mousePressed", "mouseReleased"):
            self.call("Input.dispatchMouseEvent", type=event, button="left", x=x, y=y, clickCount=1)


class Browser:
    def __init__(self, profile, process):
        self.profile = profile
        self.pid = process["pid"]
        path = profile / "DevToolsActivePort"
        port = wait_for(lambda: path.read_text().splitlines()[0] if path.is_file() else None,
                        "debugger did not start in the temporary profile")
        require(port.isdecimal(), "invalid debugger port")
        self.http = f"http://127.0.0.1:{port}"

    def json(self, route, method=None):
        with HTTP.open(Request(self.http + route, method=method), timeout=4) as reply:
            return json.load(reply)

    def targets(self):
        return self.json("/json/list")

    def open(self, url, stack):
        with Cdp(self.json("/json/version")["webSocketDebuggerUrl"]) as manager:
            target_id = manager.call("Target.createTarget", url=url)["targetId"]
        target = wait_for(
            lambda: next((item for item in self.targets() if item["id"] == target_id), None),
            "browser did not create requested test tab",
        )
        return stack.enter_context(Cdp(target["webSocketDebuggerUrl"]))


class LocalSite(BaseHTTPRequestHandler):
    def do_GET(self):
        route = urlsplit(self.path).path
        if route in ("/blocked", "/allowed"):
            self.server.requests.append(route)
        body = b"MV3 loopback control"
        self.send_response(200)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def site(stack):
    server = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), LocalSite))
    server.requests = []
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    stack.callback(thread.join, 5)
    stack.callback(server.shutdown)
    return server, f"http://127.0.0.1:{server.server_port}"


def fixture(directory, name, version, public_key, origin, extra_permissions=(),
            cookie="vanta-mv3"):
    directory.mkdir()
    manifest = {
        "manifest_version": 3, "name": name, "version": version, "key": public_key,
        "background": {"service_worker": "worker.js"},
        "permissions": ["storage", "cookies", "offscreen", "declarativeNetRequest", *extra_permissions],
        "host_permissions": ["http://127.0.0.1/*"],
        "declarative_net_request": {"rule_resources": [
            {"id": "local_rules", "enabled": True, "path": "rules.json"},
        ]},
    }
    rules = [{
        "id": 1, "priority": 1, "action": {"type": "block"},
        "condition": {"urlFilter": f"|{origin}/blocked|", "resourceTypes": ["main_frame"]},
    }]
    files = {
        "manifest.json": json.dumps(manifest), "rules.json": json.dumps(rules),
        "worker.js": WORKER.replace("__COOKIE__", json.dumps(cookie)),
        "offscreen.js": OFFSCREEN,
        "offscreen.html": '<!doctype html><script src="offscreen.js"></script>',
        "probe.html": f"<!doctype html><title>Vanta local MV3 probe {name}</title>",
    }
    for name, content in files.items():
        (directory / name).write_text(content, encoding="utf-8")
    return directory


def fixture_key(root, name):
    private = root / f"{name}.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048",
                    "-out", private],
                   check=True, timeout=20, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    der = subprocess.check_output(
        ["openssl", "pkey", "-in", private, "-pubout", "-outform", "DER"], timeout=10,
    )
    id_chars = str.maketrans("0123456789abcdef", "abcdefghijklmnop")
    return private, base64.b64encode(der).decode(), hashlib.sha256(der).hexdigest()[:32].translate(id_chars)


def pack(browser, root, path, key):
    result = subprocess.run(
        [browser, f"--user-data-dir={root / 'packer'}", f"--pack-extension={path}",
         f"--pack-extension-key={key}"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30,
    )
    package = path.with_suffix(".crx")
    require(result.returncode == 0 and package.is_file(), "Chromium did not pack the signed CRX fixture")
    return package


def launcher(root, browser):
    if WINDOWS:
        return None
    command = root / "browser"
    command.write_text(
        "#!/bin/sh\n"
        'for arg do\n'
        '  case "$arg" in --user-data-dir=*) profile="${arg#*=}" ;; esac\n'
        'done\n'
        'if [ -f "$profile/mv3-test-unpacked" ]; then\n'
        '  IFS= read -r unpacked < "$profile/mv3-test-unpacked" || exit 2\n'
        '  set -- "--load-extension=$unpacked" "$@"\n'
        'fi\n'
        f"exec {shlex.quote(str(browser))} --remote-debugging-port=0 --lang=en-US "
        '"$@"\n'
    )
    command.chmod(0o700)
    return command


def browser_arguments(loaded):
    """Custom-mode launch flags shared by the POSIX launcher and the Windows hook."""
    if not WINDOWS:
        return None
    return ["--remote-debugging-port=0", "--lang=en-US",
            "--load-extension=" + ",".join(str(path) for path in loaded)]


def local_path(value):
    """Drop the verbatim prefix the Daemon's canonicalized stage paths carry."""
    text = str(Path(value))
    if text.startswith("\\\\?\\UNC\\"):
        text = "\\\\" + text[8:]
    elif WINDOWS and text.startswith("\\\\?\\"):
        text = text[4:]
    return Path(text)


def contains(parent, path):
    if WINDOWS:
        return os.path.normcase(str(path)).startswith(os.path.normcase(str(parent)) + os.sep)
    return path.is_relative_to(parent)


def private_payload(package, destination):
    """Unpack a verified CRX3 payload so the private package can be booted unpacked."""
    header = package.read_bytes()
    magic, version, length = struct.unpack_from("<4sII", header)
    require(magic == b"Cr24" and version == 3, "the staged private package is not CRX3")
    destination.mkdir()
    with zipfile.ZipFile(io.BytesIO(header[12 + length:])) as archive:
        for member in archive.infolist():
            name = member.filename.replace("\\", "/")
            require(not name.startswith("/") and ".." not in Path(name).parts
                    and not member.is_dir(), "private package payload escaped its directory")
            target = destination / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(archive.read(member))
    return destination


def acl_is_private(paths):
    """Windows analogue of the 0700 assertion: only our SID may reach the stage tree."""
    script = Path(tempfile.gettempdir()) / "vanta-acl-check.ps1"
    script.write_text(
        "$ErrorActionPreference='Stop'\n"
        "$id=[System.Security.Principal.WindowsIdentity]::GetCurrent()\n"
        "$out=@()\n"
        "foreach ($item in @($args) | Where-Object { $_ }) {\n"
        "  $aces=@((Get-Acl -LiteralPath $item).Access)\n"
        "  $ok=$false\n"
        "  if ($aces.Count -eq 1 -and $aces[0].AccessControlType -eq 'Allow' -and "
        "$aces[0].FileSystemRights -eq 'FullControl') {\n"
        "    try { $ok=$aces[0].IdentityReference.Translate("
        "[System.Security.Principal.SecurityIdentifier]).Value -eq $id.User.Value } "
        "catch { $ok=$aces[0].IdentityReference.Value -ieq $id.Name }\n"
        "  }\n"
        "  $out += [pscustomobject]@{count=$aces.Count; ok=$ok}\n"
        "}\n"
        "$out | ConvertTo-Json -Compress\n", encoding="utf-8")
    reply = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                            "-File", str(script), *[str(path) for path in paths]],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=120)
    require(reply.returncode == 0 and reply.stdout.strip(), "could not read the stage directory ACLs")
    results = json.loads(reply.stdout.decode())
    results = results if isinstance(results, list) else [results]
    require(len(results) == len(paths) and all(item["ok"] for item in results),
            "Daemon stage directories are not restricted to the current user")


def stop_daemon(process):
    process.stdin.close()
    try:
        process.wait(timeout=12)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=5)
        raise RuntimeError("temporary daemon failed to shut down")


def alive(pid):
    reply = subprocess.run(["tasklist", "/fi", f"PID eq {pid}", "/nh"],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=15,
                           encoding="utf-8", errors="replace")
    return str(pid) in (reply.stdout or "")


def reap(pids):
    # The Daemon owns the browser through a job object; this sweep only covers a
    # Daemon that dies before releasing its children. Graceful close first so the
    # profile flushes, then forced tree kill for anything still holding the pid.
    for pid in pids:
        subprocess.run(["taskkill", "/pid", str(pid)], stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, timeout=20)
    deadline = time.monotonic() + 15
    for pid in pids:
        while alive(pid) and time.monotonic() < deadline:
            time.sleep(0.25)
        if alive(pid):
            subprocess.run(["taskkill", "/f", "/t", "/pid", str(pid)], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=30)


def tree_digest(directory):
    entries = {}
    for path in sorted(directory.rglob("*")):
        if path.is_file():
            entries[path.relative_to(directory).as_posix()] = hashlib.sha256(
                path.read_bytes()).hexdigest()
    return entries


def stage(root, profile_id, package, kind, **fields):
    reply = daemon_rpc(root, "stageProfileExtension", profileId=profile_id,
                       source={"kind": kind, "path": str(package), **fields})
    require(reply["ok"], f"Daemon refused a valid {kind} fixture")
    return reply["extension"]


def staged_crx(root, profile_id, package, extension_id):
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    artifact = stage(root, profile_id, package, "crx", sha256=digest)
    require(artifact["extensionId"] == extension_id and artifact["sha256"] == digest,
            "Daemon staged a package with unexpected signing identity or SHA-256")
    return local_path(artifact["path"])


def management(browser, stack, extension_id):
    page = browser.open(EXTENSIONS, stack)
    developer = f"{TOOLBAR}?.querySelector('#devMode')"
    update = f"{TOOLBAR}?.querySelector('#updateNow')"
    wait_for(lambda: page.read(f"Boolean({developer})"), "native extension manager did not render")
    require(page.read(f"{developer}.checked === false"), "new profile had developer mode enabled")
    require(page.read(f"{update}.getBoundingClientRect().width === 0"),
            "manual update control was visible before enabling developer mode")
    page.click(developer)
    wait_for(lambda: page.read(f"{developer}.checked && {update}.getBoundingClientRect().width > 0"),
             "developer mode failed to expose native controls")
    require(page.read(f"!{TOOLBAR}.querySelector('#loadUnpacked').hidden"),
            "native unpacked loader was unavailable in developer mode")
    items = page.read(ITEMS)
    require(any(item["id"] == extension_id and item["state"] == "ENABLED" for item in items),
            "staged directory did not run as an enabled unpacked extension")
    page.click(developer)
    wait_for(lambda: page.read(f"{developer}.checked === false"), "developer mode did not switch off")
    page.click(developer)
    wait_for(lambda: page.read(f"{developer}.checked"), "developer mode did not switch back on")
    return page


def start_update(page):
    page.read(f"""(async () => {{
      const {{loadTimeData}} = await import('chrome://resources/js/load_time_data.js');
      const toast = {MANAGER}.querySelector('cr-toast-manager');
      const label = toast.shadowRoot.getElementById('content');
      const success = loadTimeData.getString('toolbarUpdateDone');
      globalThis.mv3Update = 'idle';
      new MutationObserver(() => {{
        globalThis.mv3Update = label.textContent === success ? 'complete' : 'running';
      }}).observe(label, {{childList:true, subtree:true, characterData:true}});
    }})()""")
    page.click(f"{TOOLBAR}.querySelector('#updateNow')")
    wait_for(lambda: page.read("globalThis.mv3Update !== 'idle'"),
             "native developer update action did not start")


def web_store(browser, page, stack):
    link = (
        f"{MANAGER}?.querySelector('extensions-sidebar')?.shadowRoot"
        f"?.querySelector('a[href^=\"https://{STORE_HOST}/\"]')"
    )
    href = wait_for(lambda: page.read(f"{link}?.href"), "native Web Store link is missing")
    require(urlsplit(href).hostname == STORE_HOST, "incorrect Web Store entry")
    page.click(link)
    target = wait_for(
        lambda: next((item for item in browser.targets()
                      if urlsplit(item["url"]).hostname == STORE_HOST), None),
        "Web Store entry did not navigate to the official host",
    )
    store = stack.enter_context(Cdp(target["webSocketDebuggerUrl"]))
    wait_for(lambda: store.read(
        f"location.hostname === {json.dumps(STORE_HOST)} && document.readyState === 'complete' "
        "&& Boolean(document.title) && !document.querySelector('#main-frame-error')"),
        "official Web Store page did not successfully load", timeout=25)
    print("PASS: chrome://extensions Web Store entry navigated and loaded the official page")


def check_dnr(browser, origin, server, stack):
    good = browser.open(f"{origin}/allowed", stack)
    wait_for(lambda: good.read("document.body?.innerText === 'MV3 loopback control'"),
             "DNR positive control did not reach loopback")
    blocked = browser.open("about:blank", stack)
    result = blocked.call("Page.navigate", url=f"{origin}/blocked")
    require(result.get("errorText") == "net::ERR_BLOCKED_BY_CLIENT",
            "MV3 declarative rule did not block the test navigation")
    require("/allowed" in server.requests and "/blocked" not in server.requests,
            "DNR browser result did not match the loopback observations")


def probe(page, origin, marker):
    message = json.dumps({"target": "worker", "url": origin, "marker": marker})
    return page.read(f"""(async () => {{
      const result = await chrome.runtime.sendMessage({message});
      if (result.error) throw Error(result.error);
      const marker = {json.dumps(marker)};
      if (marker !== null) localStorage.setItem('extension-origin', marker);
      return {{...result, originData: localStorage.getItem('extension-origin')}};
    }})()""")


def check_isolation(browsers, extension_id, origin, server, stack, label="unpacked MV3"):
    pages = [browser.open(f"chrome-extension://{extension_id}/probe.html", stack)
             for browser in browsers]
    for page in pages:
        wait_for(lambda: page.read(f"globalThis.chrome?.runtime?.id === '{extension_id}'"),
                 "extension probe page failed to load")
    vacant = {"worker": True, "parsed": "offscreen-ok", "version": "1.0.0",
              "marker": None, "cookie": None, "originData": None}
    for index, marker in ((0, "fixture-a"), (1, "fixture-b")):
        require(probe(pages[index], origin, None) == vacant,
                "extension storage, cookie or origin data crossed a profile boundary")
        expected = dict(vacant, marker=marker, cookie=marker, originData=marker)
        require(probe(pages[index], origin, marker) == expected,
                "worker, offscreen DOM parsing or extension storage write failed")
    for browser, page, marker in zip(browsers, pages, ("fixture-a", "fixture-b")):
        expected = dict(vacant, marker=marker, cookie=marker, originData=marker)
        require(probe(page, origin, None) == expected, "profile marker was replaced by another profile")
        database = browser.profile / "Default/Local Extension Settings" / extension_id
        wait_for(database.is_dir, "expected a per-profile chrome.storage LevelDB")
        check_dnr(browser, origin, server, stack)
    print(f"PASS: {label} service worker, offscreen DOM, DNR and same-ID storage/cookie/origin isolation")


def installed(page, extension_id):
    return next((item for item in page.read(ITEMS) if item["id"] == extension_id), None)


def reveal(package):
    # Explorer reports success as exit code 1, so the selection is fire-and-forget
    # and the operator confirms the native dialog instead of the process status.
    if WINDOWS:
        subprocess.Popen(["explorer", "/select,", str(package)])
        time.sleep(0.6)
    else:
        subprocess.run(["open", "-R", package], check=True, timeout=15)


def native_install(browser, page, stack, extension_id, first_crx, stage_update):
    page.read(f"document.title = {json.dumps(NATIVE_TAB)}")

    def step(package, instruction):
        page.call("Page.bringToFront")
        reveal(package)
        print(f"{instruction} Test tab: {NATIVE_TAB}.", flush=True)
        input("Press Enter once the native dialog has closed. ")
    step(first_crx, "Drag the selected test .crx into chrome://extensions and cancel the Chromium prompt.")
    require(installed(page, extension_id) is None, "cancelled CRX was installed")
    step(first_crx, "Drag the same test .crx again and approve its Chromium install prompt.")
    wait_for(lambda: (installed(page, extension_id) or {}).get("version") == "1.0.0",
             "Chromium did not install the native signed package")
    require((installed(page, extension_id) or {}).get("state") == "ENABLED",
            "approved CRX is not enabled")
    update_crx = stage_update()
    require((installed(page, extension_id) or {}).get("version") == "1.0.0",
            "staging a signed update changed the installed version without native action")
    step(update_crx, "Drag the selected higher-version fixture and approve its native permissions.")
    wait_for(lambda: (installed(page, extension_id) or {}).get("version") == "2.0.0",
             "Chromium did not apply the approved signed update")
    result = installed(page, extension_id)
    require(result["state"] == "ENABLED", "approved updated CRX is not enabled")
    probe_page = browser.open(f"chrome-extension://{extension_id}/probe.html", stack)
    wait_for(lambda: probe_page.read("globalThis.chrome?.permissions?.contains({permissions:['tabs']})"),
             "the approved update did not receive its newly requested permission")
    print("PASS: native CRX cancellation, signed installation and explicit permission-increasing update")


def record(failures, error):
    reason = str(error)
    print(f"PENDING: {reason}", file=sys.stderr, flush=True)
    failures.append(reason)


def run(browser, daemon, interactive, automated=False):
    with ExitStack() as stack:
        tmp = Path(stack.enter_context(tempfile.TemporaryDirectory(
            prefix="vt404-", dir=None if WINDOWS else "/tmp"))).resolve()
        root = tmp / "ipc"
        server, origin = site(stack)
        _, dev_key, dev_id = fixture_key(tmp, "developer")
        crx_key, crx_public, crx_id = fixture_key(tmp, "signed")
        private_key, private_public, private_id = fixture_key(tmp, "private")
        unpacked = fixture(tmp / "dev", "Vanta MV3 Local Matrix", "1.0.0", dev_key, origin)
        signed = pack(browser, tmp, fixture(
            tmp / "first", "Vanta MV3 Signed Matrix", "1.0.0", crx_public, origin), crx_key)
        update = pack(browser, tmp, fixture(
            tmp / "update", "Vanta MV3 Signed Matrix", "2.0.0", crx_public, origin, ("tabs",)), crx_key)
        package = pack(browser, tmp, fixture(
            tmp / "private", "Vanta MV3 Private Package", "1.0.0", private_public, origin,
            cookie="vanta-mv3-private"), private_key)
        loaded = tmp / "private-loaded"
        command = launcher(tmp, browser)
        arguments = browser_arguments([unpacked, loaded])
        env = dict(os.environ, VANTA_IPC_DIR=str(root), VANTA_BROWSER_MODE="custom",
                   VANTA_BROWSER_BIN=str(command or browser))
        if arguments is not None:
            env["VANTA_TEST_BROWSER_ARGS"] = json.dumps(arguments)
        daemon_process = subprocess.Popen(
            [daemon, "--parent-stdio"], env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
        )
        stack.callback(stop_daemon, daemon_process)
        wait_daemon(root, daemon_process)
        ids = [str(uuid4()), str(uuid4())]
        artifacts = [stage(root, profile_id, unpacked, "unpacked") for profile_id in ids]
        # Windows: the Daemon forwards VANTA_IPC_DIR verbatim and Chromium matches
        # --user-data-dir literally, so resolve() would expand an 8.3 temp path and
        # break the second profile's process handoff.
        directories = [(root / "local-profiles" / profile_id) for profile_id in ids]
        if not WINDOWS:
            directories = [directory.resolve() for directory in directories]
        paths = [local_path(artifact["path"]) for artifact in artifacts]
        require(not paths[0].samefile(paths[1]) and all(
            contains(profile, path) for path, profile in zip(paths, directories)),
                "unpacked source was shared between profiles")
        if WINDOWS:
            acl_is_private([*paths, *(directory / "vanta-extension-sources"
                                      for directory in directories)])
        else:
            require(all(stat.S_IMODE(path.stat().st_mode) == 0o700 for path in paths),
                    "unpacked stage directory did not keep private permissions")
        for path in paths:
            require(tree_digest(path) == tree_digest(unpacked),
                    "Daemon stage copy differs from the directory the browser loads")
        if command is not None:
            for directory, path in zip(directories, paths):
                (directory / "mv3-test-unpacked").write_text(f"{path},{loaded}\n")
        rejected = daemon_rpc(
            root, "stageProfileExtension", profileId=ids[0],
            source={"kind": "crx", "path": str(signed), "sha256": "00" * 32},
        )
        require(not rejected["ok"] and rejected["error"] == "invalid_argument",
                "IPC accepted a CRX with the wrong expected SHA-256")
        first_crx = staged_crx(root, ids[0], signed, crx_id)
        if not interactive:
            staged_crx(root, ids[0], update, crx_id)
        private_crx = staged_crx(root, ids[0], package, private_id)
        require(contains(directories[0], private_crx)
                and private_crx.read_bytes() == package.read_bytes(),
                "private package has no verified physical stage inside its own profile")
        private_payload(private_crx, loaded)
        require(tree_digest(loaded) == tree_digest(tmp / "private"),
                "private package payload differs from the signed source directory")
        print("PASS: Daemon unpacked mounts are private; native CRX signing identity and digests verified")
        browsers = []
        for profile_id, directory in zip(ids, directories):
            reply = daemon_rpc(root, "startProfile", profileId=profile_id)
            require(reply["ok"] and reply["process"]["status"] == "running",
                    "prebuilt custom Chromium did not acknowledge the Daemon startup")
            browsers.append(Browser(directory, reply["process"]))
        if WINDOWS:
            stack.callback(reap, [instance.pid for instance in browsers])
        require(browsers[0].pid != browsers[1].pid, "profiles share a browser process")
        pages = [management(instance, stack, dev_id) for instance in browsers]
        print("PASS: chrome://extensions, developer mode, unpacked loading and Update control visibility")
        check_isolation(browsers, dev_id, origin, server, stack)
        for page in pages:
            require((installed(page, private_id) or {}).get("state") == "ENABLED",
                    "the private package stage did not boot as an enabled extension")
        check_isolation(browsers, private_id, origin, server, stack, label="private CRX3 payload")
        failures = []
        try:
            start_update(pages[0])
        except RuntimeError as error:
            record(failures, error)
        try:
            web_store(browsers[0], pages[0], stack)
        except RuntimeError as error:
            record(failures, error)
        manual = "native CRX consent and the signed permission-increasing update need --interactive"
        if interactive:
            native_install(browsers[0], pages[0], stack, crx_id, first_crx,
                           lambda: staged_crx(root, ids[0], update, crx_id))
            require(installed(pages[1], crx_id) is None, "native CRX install leaked to the other profile")
        elif automated:
            print(f"PENDING (manual): {manual} in a GUI session.", flush=True)
        else:
            record(failures, manual)
        try:
            wait_for(lambda: pages[0].read("globalThis.mv3Update === 'complete'"),
                     "manual update did not report completion", timeout=30)
            print("PASS: native developer Update action completed")
        except RuntimeError as error:
            record(failures, error)
        require(not failures, "; ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--top", type=int, default=20, choices=[20],
                        help="T-404 entry point for the controlled capability matrix")
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or BINARY)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    parser.add_argument("--interactive", action="store_true", default=sys.stdin.isatty(),
                        help="drive Chromium native GUI consent (automatic when stdin is a terminal)")
    parser.add_argument("--no-interactive", action="store_true",
                        help="run the automated legs only and report native CRX consent as pending")
    args = parser.parse_args()
    try:
        require(sys.platform in ("darwin", "win32"), "this runner needs a native macOS or Windows session")
        require(shutil.which("node") and shutil.which("openssl"), "Node with WebSocket and OpenSSL are required")
        if WINDOWS:
            require(all(shutil.which(tool) for tool in ("taskkill", "tasklist", "powershell")),
                    "Windows process reclaim and ACL inspection tools are required")
        browser, daemon = args.browser.expanduser().resolve(), args.daemon.expanduser().resolve()
        require(all(os.access(path, os.X_OK) for path in (browser, daemon)),
                "prebuilt custom Chromium and a current built Daemon are required")
        print("Running the controlled MV3 capability matrix with two independent custom profiles.", flush=True)
        run(browser, daemon, args.interactive and not args.no_interactive, args.no_interactive)
    except (RuntimeError, OSError, EOFError, KeyError, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr, flush=True)
        return 1
    except KeyboardInterrupt:
        print("MV3 matrix interrupted while awaiting native verification.", file=sys.stderr)
        return 130
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
