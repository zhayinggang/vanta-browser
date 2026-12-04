#!/usr/bin/env python3
"""Exercise the desktop bookmark bridge with two real devices and the local Go API."""

import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from uuid import UUID, uuid4

from extensions_desktop import BINARY as PREBUILT
from extensions_desktop import Browser, Cdp, fixture_key, stop_daemon
from profile_matrix import daemon_rpc, require, wait_daemon


REPO = Path(__file__).resolve().parents[2]
SERVER = REPO / "server"
DAEMON_TARGET = REPO / "desktop/daemon/target"
EXE = ".exe" if sys.platform == "win32" else ""
DAEMON = next((binary for mode in ("release", "debug")
               if (binary := DAEMON_TARGET / mode / ("vanta-daemon" + EXE)).is_file()),
              DAEMON_TARGET / "debug" / ("vanta-daemon" + EXE))
SYNC = "/api/v1/bookmarks/sync"
SHARED = str(UUID(int=0))
DIGITS = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
HEALTH = "/healthz"
LABELS = {
    "synced": ("Bookmarks synced", "书签已同步"),
    "syncing": ("Bookmarks syncing", "书签同步中"),
    "offline": ("Bookmarks pending offline", "书签离线待同步"),
    "failed": ("Retry bookmark sync", "书签同步异常，点击重试"),
}
HTTPS_REQUEST = """const fs = require('node:fs'), https = require('node:https');
const {origin, path, ca, token, payload} = JSON.parse(fs.readFileSync(0, 'utf8'));
const request = https.request(new URL(path, origin), {
  method: payload === null ? 'GET' : 'POST', ca: fs.readFileSync(ca), minVersion:'TLSv1.3',
  headers: {...(token && {Authorization: 'Bearer ' + token}),
            'Accept':'application/json', 'Content-Type':'application/json'}
}, response => {
  let body = '';
  response.setEncoding('utf8');
  response.on('data', chunk => body += chunk);
  response.on('end', () => process.stdout.write(JSON.stringify([response.statusCode, body])));
});
request.setTimeout(8000, () => request.destroy());
request.on('error', () => process.exitCode = 1);
request.end(payload === null ? undefined : JSON.stringify(payload));
"""


def wait_for(get, message, timeout=15, interval=0.06):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = get()
        if result:
            return result
        time.sleep(interval)
    raise RuntimeError(message)


def checked(argv, message, **kwargs):
    result = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs)
    require(result.returncode == 0, message)
    return result.stdout


def stop_process(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=8)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def fixture_certificate(directory):
    ca = directory / "ca.pem"
    ca_key = directory / "ca.key"
    leaf = directory / "leaf.pem"
    leaf_key = directory / "leaf.key"
    csr = directory / "server.csr"
    extensions = directory / "tls.ext"
    extensions.write_text("subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n"
                          "keyUsage=digitalSignature\nextendedKeyUsage=serverAuth\n")
    for options in (
        ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj",
         "/CN=Vanta loopback test CA", "-keyout", ca_key, "-out", ca],
        ["req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=127.0.0.1",
         "-keyout", leaf_key, "-out", csr],
        ["x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key, "-CAcreateserial",
         "-days", "1", "-extfile", extensions, "-out", leaf],
    ):
        checked(["openssl", *options], "could not generate the loopback TLS fixture", timeout=20)
    return ca, leaf, leaf_key


class Backend:
    def __init__(self, directory, stack):
        password = secrets.token_hex(24)
        self.database = self.container(
            stack, 5432, "postgres:16-alpine",
            flags=["-e", "POSTGRES_PASSWORD", "-e", "POSTGRES_DB=vanta_bridge"],
            env=dict(os.environ, POSTGRES_PASSWORD=password),
        )
        cache = self.container(
            stack, 6379, "redis:7-alpine",
            args=["redis-server", "--save", "", "--appendonly", "no"],
        )
        for command in (
            ["docker", "exec", self.database, "pg_isready", "-q", "-h", "127.0.0.1", "-d", "vanta_bridge"],
            ["docker", "exec", cache, "redis-cli", "ping"],
        ):
            wait_for(lambda: subprocess.run(command, capture_output=True, timeout=5).returncode == 0,
                     "disposable PostgreSQL or Redis did not become ready", timeout=40)
        self.sql((SERVER / "migrations/0001_init.sql").read_bytes())
        self.ca, leaf, key = fixture_certificate(directory)
        self.directory = directory
        self.binary = directory / ("vanta-api" + EXE)
        checked(["go", "build", "-o", self.binary, "./cmd/api"],
                "could not build the Vanta API fixture", cwd=SERVER, timeout=180)
        self.environment = {key: val for key, val in os.environ.items() if not key.startswith("VANTA_")}
        self.environment.update({
            "VANTA_DATABASE_URL": f"postgres://postgres:{password}@127.0.0.1:"
                                  f"{self.port(self.database, 5432)}/vanta_bridge?sslmode=disable",
            "VANTA_REDIS_ADDR": f"redis://127.0.0.1:{self.port(cache, 6379)}",
            "VANTA_TLS_CERT": str(leaf),
            "VANTA_TLS_KEY": str(key),
            "VANTA_OTP_HMAC_KEY": base64.b64encode(secrets.token_bytes(32)).decode(),
            "VANTA_JWT_ED25519_SEED": base64.b64encode(secrets.token_bytes(32)).decode(),
            "VANTA_JWT_ISSUER": "vanta-bookmark-loopback",
            "VANTA_JWT_AUDIENCE": "vanta-api",
        })
        self.port_number = 0
        self.process = None
        stack.callback(self.stop)
        self.start()
        self.account = "bridge-fixture@example.invalid"
        self.password = secrets.token_hex(16)
        self.create_account()
        self.token = self.request("/api/v1/auth/login", {
            "method": "password", "account": self.account, "password": self.password,
            "device": {"device_id": str(uuid4()), "platform": "macos"},
        }, auth=False)["access_token"]

    @staticmethod
    def container(stack, port, image, flags=(), args=(), env=None):
        container = checked(
            ["docker", "run", "--pull=never", "-d", "--label", "vanta.test=bookmark-bridge",
             "-p", f"127.0.0.1::{port}", *flags, image, *args],
            f"could not start disposable {image}", env=env, timeout=30,
        ).decode().strip()
        stack.callback(checked, ["docker", "rm", "-f", "-v", container],
                       "could not remove the disposable bookmark test container", timeout=30)
        return container

    @staticmethod
    def port(container, port):
        address = checked(["docker", "port", container, f"{port}/tcp"],
                          "missing loopback port on test container", timeout=5).decode().strip()
        require(address.startswith("127.0.0.1:"), "database is not isolated on loopback")
        return int(address.split(":")[1])

    def sql(self, statement):
        return checked(["docker", "exec", "-i", self.database, "psql", "-XqAt",
                        "-U", "postgres", "-d", "vanta_bridge", "-v", "ON_ERROR_STOP=1"],
                       "disposable PostgreSQL fixture command failed", input=statement, timeout=15)

    def create_account(self):
        password_hash = checked(
            ["node", "-e", """const c = require('node:crypto'), fs = require('node:fs');
                const salt = c.randomBytes(16);
                const digest = c.argon2Sync('argon2id', {
                  message: fs.readFileSync(0), nonce:salt, parallelism:4, tagLength:32,
                  memory:65536, passes:3
                });
                const b64 = bytes => bytes.toString('base64').replace(/=+$/, '');
                process.stdout.write('$argon2id$v=19$m=65536,t=3,p=4$'+b64(salt)+'$'+b64(digest));"""],
            "could not create the isolated test account hash",
            input=self.password.encode(), timeout=20,
        ).decode()
        self.sql(f"INSERT INTO users(email,password_hash) VALUES ('{self.account}','{password_hash}');"
                 .encode())

    def start(self):
        log = self.directory / "api.log"
        with log.open("w") as output:
            self.process = subprocess.Popen(
                [self.binary], env=dict(self.environment, VANTA_LISTEN=f"127.0.0.1:{self.port_number}"),
                stdout=output, stderr=subprocess.STDOUT,
            )

        def listening():
            require(self.process.poll() is None, "Vanta API exited during test startup")
            return re.search(r"Vanta API listening on 127\.0\.0\.1:(\d+) \(TLS 1\.3\)",
                             log.read_text())
        self.port_number = int(wait_for(listening, "Vanta API did not listen on loopback").group(1))
        self.origin = f"https://127.0.0.1:{self.port_number}"
        require(self.request(HEALTH, auth=False)["status"] == "ok", "Vanta API did not become healthy")

    def stop(self):
        if self.process is not None:
            stop_process(self.process)
            self.process = None

    def request(self, path, payload=None, auth=True):
        status, body = json.loads(checked(
            ["node", "-e", HTTPS_REQUEST], "loopback TLS request failed",
            input=json.dumps({"origin": self.origin, "path": path, "ca": str(self.ca),
                              "token": self.token if auth else None, "payload": payload}).encode(),
            timeout=10,
        ))
        require(status == 200, f"isolated Vanta API returned HTTP {status}")
        return json.loads(body)

    def snapshot(self):
        return self.request(SYNC)

    def seed(self, count):
        snapshot = self.snapshot()
        roots = {node["root_kind"]: node["node_uuid"] for node in snapshot["nodes"]}
        require(set(roots) == {"bookmark_bar", "other"}, "producer has incorrect permanent roots")
        ops = []
        parents = []
        folders = min(count // 2, max(2, count // 100))
        for index in range(count):
            folder = index < folders
            child = str(uuid4())
            if folder:
                parent = roots["other" if index % 2 else "bookmark_bar"]
                parents.append(child)
                title = f"Fixture group {index:04d}"
                url = None
            else:
                parent = parents[(index - folders) % folders]
                title = f"Fixture item {index:05d}"
                url = f"https://bookmark-fixture.example.invalid/{index}"
            number = (index + 1) * (62 ** 16 - 1) // (count + 1)
            rank = []
            for _ in range(16):
                number, digit = divmod(number, 62)
                rank.append(DIGITS[digit])
            ops.append({"op": "create", "node": {
                "node_uuid": child, "parent_uuid": parent, "title": title, "url": url,
                "node_type": "folder" if folder else "url", "rank_key": "".join(reversed(rank)),
            }})
        version = snapshot["sync_version"]
        for index in range(0, len(ops), 256):
            ack = self.request(SYNC, {"scope_id": SHARED, "batch_id": str(uuid4()),
                                      "base_version": version, "ops": ops[index:index+256]})
            version = ack["new_version"]
        return version


def new_device(stack, directory, daemon, launcher, backend, extra_args=None):
    device = directory / ("device-" + secrets.token_hex(3))
    env = dict(os.environ, VANTA_IPC_DIR=str(device), VANTA_BROWSER_MODE="custom",
               VANTA_BROWSER_BIN=str(launcher), VANTA_API_ORIGIN=backend.origin,
               VANTA_API_CA_CERT=str(backend.ca))
    if extra_args is not None:
        env["VANTA_TEST_BROWSER_ARGS"] = json.dumps(extra_args)
    process = subprocess.Popen([daemon, "--parent-stdio"], env=env, stdin=subprocess.PIPE,
                               stdout=subprocess.DEVNULL)
    stack.callback(stop_daemon, process)
    wait_daemon(device, process)
    authenticated = daemon_rpc(device, "login", input={"method": "password",
                               "account": backend.account, "password": backend.password})
    require(authenticated["ok"] and authenticated["state"]["account"], "real device login failed")

    def revoke():
        if process.poll() is None:
            try:
                daemon_rpc(device, "logout", clearLocalData=True)
            except (RuntimeError, OSError):
                pass
    stack.callback(revoke)
    return device


def launch_profile(device, stack, driver_url):
    profile_id = str(uuid4())
    reply = daemon_rpc(device, "startProfile", profileId=profile_id)
    require(reply["ok"] and reply["process"]["status"] == "running",
            "custom Chromium failed its real Daemon bootstrap")
    # Windows: the daemon forwards VANTA_IPC_DIR verbatim and Chromium matches
    # --user-data-dir literally, so resolve() (which expands 8.3 short paths)
    # would break the DevToolsActivePort lookup behind the running process.
    profile = (device / "local-profiles" / profile_id)
    if sys.platform != "win32":
        profile = profile.resolve()
    instance = Browser(profile, reply["process"])
    tab = instance.open(driver_url, stack)
    wait_for(lambda: tab.read("typeof globalThis.chrome?.bookmarks?.getTree === 'function'"),
             "temporary bookmark extension could not access the real BookmarkModel")
    return instance, tab


INSPECT_TREE = """(async () => {
  const [root] = await chrome.bookmarks.getTree();
  const result = {count:0, bar:null, other:null, data:[]};
  const permanents = root.children.slice(0,2);
  for (const [i, permanent] of permanents.entries()) {
    result[i === 0 ? 'bar' : 'other'] = {
      id: permanent.id, title: permanent.title,
      folders: (permanent.children||[]).slice(0,3).map(({id,title}) => ({id,title}))
    };
    const stack = (permanent.children||[]).map(node => [i,node]).reverse();
    while (stack.length) {
      const [parent,node] = stack.pop();
      const index = result.count++;
      result.data.push([parent,node.title,node.url||null]);
      for (const child of (node.children||[]).slice().reverse()) stack.push([index+2,child]);
    }
  }
  const bytes = new TextEncoder().encode(JSON.stringify(result.data));
  result.digest = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)));
  delete result.data;
  return result;
})()"""


def root_nodes(tab, expected):
    def read():
        output = tab.read(INSPECT_TREE + ".catch(error => ({error:String(error)}))")
        require("error" not in output, f"native bookmark projection read failed ({output.get('error')})")
        return output if output["count"] == expected else None
    return wait_for(read,
                    f"the complete {expected:,}-node native projection did not arrive", timeout=25)


def watch_native_ax(browser, stack):
    page = browser.open("chrome://accessibility/", stack)
    wait_for(lambda: page.read("Boolean(document.querySelector('button[id^=browser_][id$=-showOrRefreshTree]'))"),
             "Chromium native accessibility inspector did not enumerate the test window")
    page.read("""(() => {
      const delay = document.getElementById('native-ui-delay');
      if (delay) delay.value = 0;
      const filter = document.getElementById('filter-allow');
      if (filter) filter.value = '*';
    })()""")
    return page


def badge(page, phase):
    return page.read(f"""(async () => {{
      const labels = {json.dumps(LABELS[phase])};
      const btn = document.querySelector('button[id^=browser_][id$=-showOrRefreshTree]');
      if (!btn) return false;
      const id = btn.id.split('-')[0] + '-tree';
      if (document.getElementById(id)?.style.display === 'none') {{
        // The diagnostics page may hide a tree after a repeated click.
        document.getElementById(id).style.display = '';
      }}
      btn.click();
      await new Promise(resolve => setTimeout(resolve, 40));
      const text = document.getElementById(id)?.textContent || '';
      return text.split(/[+]+(?=id=)/).some(row => row.includes('class_name=BookmarkBadge')
        && !row.includes(' INVISIBLE ') && labels.some(label => row.includes(label)));
    }})()""")


def click_retry(browser):
    # Use Chromium's own native Views inspector, bound to this temporary
    # profile's loopback port. Page CDP cannot click the browser toolbar.
    port_file = browser.profile / "UIDevToolsActivePort"
    port = wait_for(lambda: port_file.read_text().strip() if port_file.is_file() else None,
                    "native UI DevTools did not start")
    require(port.isdecimal(), "invalid native debugger port")
    with Cdp(f"ws://127.0.0.1:{port}/0") as native:
        walk = [native.call("DOM.getDocument")["root"]]
        matches = []
        while walk:
            node = walk.pop()
            flat = node.get("attributes", [])
            if dict(zip(flat[::2], flat[1::2])).get("class") == "BookmarkBadge":
                matches.append(node["nodeId"])
            walk.extend(node.get("children", []))
        require(len(matches) == 1, "could not identify the native retry badge in the test window")
        for event in ("mousePressed", "mouseReleased"):
            native.call("DOM.dispatchMouseEvent", nodeId=matches[0],
                        event={"type": event, "x": 7, "y": 7, "button": "left", "wheelDirection": "none"})


def create(tab, parent, title):
    payload = {"parentId": parent, "title": title,
               "url": f"https://bookmark-fixture.example.invalid/{title}"}
    return tab.read(f"chrome.bookmarks.create({json.dumps(payload)})")["id"]


def search(tab, title):
    return tab.read(f"chrome.bookmarks.search({json.dumps({'title': title})})")


def keyboard_bookmark_bar(browser, stack):
    settings = browser.open("chrome://settings/appearance", stack)
    key = "bookmark_bar.show_on_all_tabs"
    read = f"chrome.settingsPrivate.getPref({json.dumps(key)}).then(p => p.value)"
    wait_for(lambda: settings.read("typeof chrome.settingsPrivate?.getPref === 'function'"),
             "bookmark-bar preferences were unavailable")
    shortcut, modifiers = (("Cmd+Shift+B", 4 | 8) if sys.platform == "darwin"
                           else ("Ctrl+Shift+B", 2 | 8))
    initial = settings.read(read)
    require(isinstance(initial, bool), f"bookmark bar visibility pref is not a boolean: {initial!r}")
    if sys.platform == "darwin":
        require(initial is True, "the bookmark bar was not visible by default")
    settings.call("Page.bringToFront")
    # The Windows product profile ships with the bar hidden, so verify the
    # toggle net-effect (flip away and back) instead of a fixed default.
    # Windows accelerators only match rawKeyDown events; macOS accepts keyDown.
    keydown = "rawKeyDown" if sys.platform == "win32" else "keyDown"
    native = 66 if sys.platform == "win32" else 11
    for expected in (not initial, initial):
        for event in (keydown, "keyUp"):
            settings.call("Input.dispatchKeyEvent", type=event, modifiers=modifiers,
                          key="B", text="B", unmodifiedText="b", code="KeyB",
                          windowsVirtualKeyCode=66, nativeVirtualKeyCode=native)
        wait_for(lambda: settings.read(read) is expected,
                 f"{shortcut} did not toggle the native bookmark bar", timeout=3)
    print(f"PASS: native bookmark bar starts at {initial} and {shortcut} toggles it away and back")


def run(args):
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(
            prefix="vt403-", dir=None if sys.platform == "win32" else "/tmp"))).resolve()
        backend = Backend(directory, stack)
        initial_version = backend.seed(args.nodes)
        print(f"Seeded {args.nodes:,} ordinary nodes and two roots in real PostgreSQL.")
        _, key, extension_id = fixture_key(directory, "bookmarks-driver")
        extension = directory / "driver"
        extension.mkdir()
        (extension / "manifest.json").write_text(json.dumps({
            "manifest_version": 3, "name": "Vanta temporary bookmark test", "version": "1.0.0",
            "key": key, "permissions": ["bookmarks"],
        }))
        (extension / "probe.html").write_text("<!doctype html><title>Vanta bookmark bridge test</title>")
        debug_flags = ['--remote-debugging-port=0', '--enable-ui-devtools=0',
                       '--enable-features=ui-debug-tools-enable-synthetic-events', '--lang=en-US']
        test_flags = [f'--load-extension={extension}', *debug_flags]
        if sys.platform == "win32":
            # A .cmd wrapper cannot stand in for the sh launcher below: the
            # bootstrap hello must carry the direct child's pid, so the daemon
            # appends these flags itself via VANTA_TEST_BROWSER_ARGS.
            launcher, extra_args = args.browser, test_flags
        else:
            launcher = directory / "browser"
            launcher.write_text("#!/bin/sh\nexec " + shlex.quote(str(args.browser)) + " "
                                + " ".join(shlex.quote(flag) for flag in test_flags)
                                + ' "$@"\n')
            launcher.chmod(0o700)
            extra_args = None
        devices = [new_device(stack, directory, args.daemon, launcher, backend, extra_args)
                   for _ in range(2)]
        ids = [(device / "device.id").read_text() for device in devices]
        require(len(set(ids)) == 2, "the online test needs two independent SDK device identities")
        driver_url = f"chrome-extension://{extension_id}/probe.html"
        instances = [launch_profile(device, stack, driver_url) for device in devices]
        (a, left), (b, right) = instances
        initial_a, initial_b = (root_nodes(page, args.nodes) for page in (left, right))
        require(initial_a["digest"] == initial_b["digest"], "initial native trees differ")
        require(initial_a["bar"]["folders"][0]["title"] == "Fixture group 0000"
                and initial_a["other"]["folders"][0]["title"] == "Fixture group 0001",
                "the two cloud roots did not map to the two native permanent roots")
        require(backend.snapshot()["sync_version"] == initial_version,
                "applying the initial projection echoed changes to the API")
        print("PASS: two native BookmarkModels applied every seeded node under the correct root")
        failures = []
        ax = None
        try:
            keyboard_bookmark_bar(a, stack)
        except RuntimeError as error:
            failures.append(str(error))
        try:
            ax = watch_native_ax(a, stack)
            wait_for(lambda: badge(ax, "synced"), "native avatar did not expose the synced badge", timeout=5)
            print("PASS: native avatar exposes the synced badge")
        except RuntimeError as error:
            failures.append(str(error))

        source = initial_a["bar"]["folders"][0]["id"]
        destination = initial_a["other"]["folders"][0]["id"]
        destination_b = initial_b["other"]["folders"][0]["id"]
        prior = left.read(f"chrome.bookmarks.getChildren({json.dumps(source)})")
        victim_ids = [node["id"] for node in prior[:2]]
        victim_titles = [node["title"] for node in prior[:2]]
        syncing = None
        if ax is not None:
            observer = stack.enter_context(ThreadPoolExecutor(max_workers=1))
            syncing = observer.submit(wait_for, lambda: badge(ax, "syncing"),
                                      "native avatar did not expose the syncing badge", 2, 0.03)
        begin = time.monotonic()
        edited = create(left, source, "bridge-edit")
        left.read(f"""(async () => {{
          await chrome.bookmarks.update({json.dumps(edited)},{{title:'bridge-updated'}});
          await chrome.bookmarks.move({json.dumps(edited)},{{parentId:{json.dumps(destination)},index:0}});
          await Promise.all({json.dumps(victim_ids)}.map(id => chrome.bookmarks.removeTree(id)));
          return true;
        }})()""")
        def seen_on_b():
            matches = search(right, "bridge-updated")
            return (matches and matches[0]["parentId"] == destination_b
                    and not any(search(right, title) for title in victim_titles))

        wait_for(seen_on_b, "online batch did not reach the second device", timeout=6, interval=0.025)
        elapsed = time.monotonic() - begin
        print(f"Online edit, move and grouped delete on the {args.nodes:,}-node tree converged in {elapsed:.3f}s.")
        if elapsed > 2:
            failures.append(f"online convergence {elapsed:.3f}s exceeded 2s")
        if syncing is not None:
            try:
                syncing.result()
                print("PASS: native avatar exposes the syncing badge")
            except RuntimeError as error:
                failures.append(str(error))
        expected = args.nodes - len(victim_ids) + 1
        require(root_nodes(left, expected)["digest"] == root_nodes(right, expected)["digest"],
                "full native order and contents diverged after the incremental edit")
        committed = backend.snapshot()["sync_version"]
        time.sleep(1.25)
        require(backend.snapshot()["sync_version"] == committed,
                "remote application emitted observer writes back to the Go API")
        print("PASS: full native order agrees and cloud version stays fixed after remote apply")

        backend.stop()
        create(left, source, "bridge-offline")
        if ax is not None:
            try:
                wait_for(lambda: badge(ax, "offline"), "native avatar did not expose offline pending",
                         timeout=16)
                print("PASS: native avatar exposes the offline-pending badge")
            except RuntimeError as error:
                failures.append(str(error))
        backend.start()
        wait_for(lambda: search(right, "bridge-offline"), "SDK did not replay the offline edit",
                 timeout=22)
        print("PASS: real API disconnect and reconnect replayed the offline edit")

        # Fault the isolated snapshot while keeping the service online. A
        # folder-only parent invariant is checked when the SDK applies a pull.
        before_fault = backend.snapshot()
        leaf, invalid_parent = [node for node in before_fault["nodes"] if node["node_type"] == "url"][:2]
        leaf_id = str(UUID(leaf["node_uuid"]))
        invalid_id = str(UUID(invalid_parent["node_uuid"]))
        parent_id = str(UUID(leaf["parent_uuid"]))
        version = int(before_fault["sync_version"]) + 1
        backend.sql(f"BEGIN; UPDATE bookmark_sync_state SET latest_version={version}; "
                    f"UPDATE bookmark_nodes SET parent_uuid='{invalid_id}', version={version} "
                    f"WHERE node_uuid='{leaf_id}'; COMMIT;".encode())
        try:
            failed_sync = daemon_rpc(devices[0], "syncNow")
            require(not failed_sync["ok"], "the SDK accepted the faulty cloud tree")
            create(left, source, "bridge-retry")
            if ax is not None:
                wait_for(lambda: badge(ax, "failed"), "native avatar did not expose the retry badge",
                         timeout=12)
                print("PASS: native avatar exposes the failed badge and retry action")
        except RuntimeError as error:
            failures.append(str(error))
        finally:
            backend.sql(f"UPDATE bookmark_nodes SET parent_uuid='{parent_id}' WHERE node_uuid='{leaf_id}';".encode())
        click_retry(a)
        wait_for(lambda: search(right, "bridge-retry"), "native retry did not converge", timeout=15)
        print("PASS: native retry synchronized the retained edit")

        # Reuse the first device's SDK for a second live Profile. Its local
        # projection must reach both BookmarkModels while the API is down.
        require(daemon_rpc(devices[1], "stopProfile", profileId=b.profile.name)["ok"],
                "could not stop the independent recipient before local fanout")
        _, local = launch_profile(devices[0], stack, driver_url)
        root_nodes(local, expected + 2)
        version = backend.snapshot()["sync_version"]
        backend.stop()
        try:
            create(left, source, "bridge-local-fanout")
            wait_for(lambda: search(local, "bridge-local-fanout"),
                     "the shared SDK did not fan out to its second native model while offline", timeout=8)
        finally:
            backend.start()
        wait_for(lambda: backend.snapshot()["sync_version"] > version,
                 "the shared SDK did not upload the edit after reconnecting", timeout=22)
        time.sleep(1.25)
        require(backend.snapshot()["sync_version"] == version + 1,
                "the local fanout recipient echoed its applied bookmark back to the API")
        print("PASS: offline same-device fanout updated both native models and committed once")
        require(not failures, "; ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nodes", type=int, default=5000)
    parser.add_argument("--browser", type=Path, default=os.environ.get("VANTA_BROWSER_BIN") or PREBUILT)
    parser.add_argument("--daemon", type=Path, default=os.environ.get("VANTA_DAEMON_BIN") or DAEMON)
    args = parser.parse_args()
    try:
        require(6 <= args.nodes <= 20000, "nodes must be between 6 and 20,000")
        require(sys.platform in ("darwin", "win32"), "the configured native runner needs macOS or Windows")
        for command in ("docker", "go", "node", "openssl"):
            require(shutil.which(command), f"{command} is required")
        for field in ("browser", "daemon"):
            binary = getattr(args, field).expanduser().resolve()
            require(os.access(binary, os.X_OK), f"missing executable {field}")
            setattr(args, field, binary)
        run(args)
    except (RuntimeError, OSError, KeyError, subprocess.SubprocessError) as error:
        print(f"FAIL: {error}", file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
