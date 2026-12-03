#!/usr/bin/env python3
"""Verify the Android Chromium package and native MV3 installation on a device."""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import http.server
import io
import json
from pathlib import Path
import re
import secrets
import struct
import subprocess
import sys
import tempfile
from threading import Thread
from urllib.parse import urlencode, urlsplit
from urllib.request import build_opener, ProxyHandler
from xml.etree import ElementTree
import zipfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "chromium-patches/tests"))
from extensions_desktop import Cdp, require, wait_for

DEFAULT_PACKAGE = "org.chromium.chrome"
ACCEPTANCE_PACKAGE = "org.chromium.chrome.vantaaccept"
PROFILE_TEST_CLASS = "io.vanta.browser.ChromiumProfileAcceptance"
PROFILE_TEST_RUNNER = "io.vanta.browser.test/androidx.test.runner.AndroidJUnitRunner"
TOOLBAR = """document.querySelector('extensions-manager')?.shadowRoot
    ?.querySelector('extensions-toolbar')?.shadowRoot"""
EXTENSIONS = "chrome://extensions/"
WORKER_JS = """
chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (sender.id !== chrome.runtime.id ||
      (!message.observe && typeof message.nonce !== "string")) {
    return false;
  }
  chrome.storage.local.get("nonce").then(async ({nonce}) => {
    if (message.observe) {
      respond({worker: self instanceof ServiceWorkerGlobalScope, previous: nonce ?? ""});
      return;
    }
    await chrome.storage.local.set({nonce: message.nonce});
    const stored = await chrome.storage.local.get("nonce");
    respond({worker: self instanceof ServiceWorkerGlobalScope,
             nonce: stored.nonce, previous: nonce ?? ""});
  }).catch(() => respond({error: true}));
  return true;
});
"""
PROBE_JS = """
const nonce = new URL(location.href).searchParams.get("nonce");
chrome.runtime.sendMessage(nonce ? {nonce} : {observe: true}).then(async (reply) => {
  const stored = await chrome.storage.local.get("nonce");
  document.body.dataset.previous = reply?.previous ?? "";
  document.body.dataset.result =
    reply?.worker === true && typeof reply?.previous === "string" &&
    (nonce ? reply.nonce === nonce && stored.nonce === nonce :
             (stored.nonce ?? "") === reply.previous) ? "pass" : "fail";
}).catch(() => { document.body.dataset.result = "fail"; });
"""


def run(command, timeout=20, **kwargs):
    result = subprocess.run(command, capture_output=True, timeout=timeout, **kwargs)
    require(result.returncode == 0, f"{command[0]} {command[1]} failed")
    return result.stdout


def wait_for_node(operation, description, timeout=12):
    def match():
        node = operation()
        return (node,) if node is not None else None

    return wait_for(match, description, timeout)[0]


def preflight(apk, generated_flags):
    require(apk is not None, "--suite preflight requires --apk")
    with zipfile.ZipFile(apk) as archive:
        names = archive.namelist()
        require("lib/arm64-v8a/libchrome.so" in names, "ARM64 Chromium library is absent")
        require(any(name.startswith("assets/resources.pak") for name in names),
                "Chromium resources are absent")
        bridge = b"ExtensionInstallDialogBridge"
        require(any(bridge in archive.read(name) for name in names
                    if re.fullmatch(r"classes\d*\.dex", name)),
                "The Android extension install dialog bridge is absent from DEX")
    if generated_flags:
        flags = generated_flags.read_text()
        for name in ("ENABLE_DESKTOP_ANDROID_EXTENSIONS", "ENABLE_EXTENSIONS_CORE"):
            require(re.search(rf"^#define BUILDFLAG_INTERNAL_{name}\(\) \(1\)$", flags, re.M),
                    f"{name} is not enabled in the generated build header")
    print("PASS ARM64 APK packages Chromium resources and the Android extension dialog")


def extension_zip(name):
    manifest = {
        "manifest_version": 3,
        "name": name,
        "version": "0.0.1",
        "permissions": ["storage"],
        "host_permissions": ["http://127.0.0.1/*"],
        "background": {"service_worker": "worker.js"},
        "action": {"default_popup": "probe.html"},
    }
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("manifest.json", json.dumps(manifest))
        archive.writestr("worker.js", WORKER_JS)
        archive.writestr("probe.html", '<!doctype html><meta charset="utf-8">\n'
                         '<script defer src="probe.js"></script><p>Vanta MV3 probe</p>')
        archive.writestr("probe.js", PROBE_JS)
    return buffer.getvalue()


def varint(value):
    result = bytearray()
    while value >= 128:
        result.append((value & 127) | 128)
        value >>= 7
    return bytes(result) + bytes([value])


def field(number, value):
    return varint(number << 3 | 2) + varint(len(value)) + value


def signed_crx(contents, directory):
    key = directory / "fixture.pem"
    run(["openssl", "genpkey", "-algorithm", "RSA", "-out", str(key),
         "-pkeyopt", "rsa_keygen_bits:2048"])
    public_key = run(["openssl", "pkey", "-in", str(key), "-pubout", "-outform", "DER"])
    raw_id = hashlib.sha256(public_key).digest()[:16]
    signed_header = field(1, raw_id)
    signature = run(
        ["openssl", "dgst", "-sha256", "-sign", str(key)],
        input=b"CRX3 SignedData\0" + struct.pack("<I", len(signed_header))
        + signed_header + contents,
    )
    proof = field(1, public_key) + field(2, signature)
    header = field(2, proof) + field(10000, signed_header)
    extension_id = "".join(chr(ord("a") + int(digit, 16)) for digit in raw_id.hex())
    return b"Cr24" + struct.pack("<II", 3, len(header)) + header + contents, extension_id


class Device:
    def __init__(self, package):
        require(re.fullmatch(r"[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+", package),
                "Invalid Android package name")
        self.package = package
        self.xml_path = f"/data/local/tmp/vanta-mv3-{secrets.token_hex(6)}.xml"

    @staticmethod
    def adb(*args, timeout=20):
        return run(["adb", "-d", *args], timeout=timeout).decode().strip()

    def select_profile(self, label, proxy_port):
        command = [
            "adb", "-d", "shell", "am", "instrument", "-w", "-r",
            "-e", "class", PROFILE_TEST_CLASS,
            "-e", "vantaProfile", label,
            "-e", "vantaProxyPort", str(proxy_port),
            PROFILE_TEST_RUNNER,
        ]
        output = []
        foreground_errors = []
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              text=True) as process:
            def observe():
                for line in process.stdout:
                    output.append(line)
                    if line.strip() == "INSTRUMENTATION_STATUS: vantaStage=host_activity_requested":
                        try:
                            launch = self.adb("shell", "am", "start", "-W", "-n",
                                              "io.vanta.browser/.MainActivity")
                            require("Status: ok" in launch, "The test host did not enter the foreground")
                        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                            foreground_errors.append(error)
                            process.terminate()
                            return

            reader = Thread(target=observe, daemon=True)
            reader.start()
            try:
                process.wait(timeout=70)
            except subprocess.TimeoutExpired as error:
                process.kill()
                process.wait()
                raise RuntimeError(f"Timed out waiting for protected profile {label}") from error
            finally:
                reader.join(timeout=25)
        if foreground_errors:
            raise RuntimeError("Unable to open the test host Activity") from foreground_errors[0]
        result = "".join(output)
        stages = re.findall(r"(?m)^INSTRUMENTATION_STATUS: vantaStage=(\w+)", result)
        reached = stages[-1] if stages else "runner start"
        require("OK (1 test)" in result and "INSTRUMENTATION_CODE: -1" in result,
                f"Protected profile instrumentation failed for {label} after {reached}")
        if label == "stop":
            return None
        scope = re.search(r"(?m)^INSTRUMENTATION_STATUS: vantaScope=([0-9a-f]{64})\r?$", result)
        require(scope is not None, "Protected profile handoff did not report a scope receipt")
        return scope.group(1)

    def check(self, apk):
        require(self.adb("get-state") == "device", "An authorized USB device is required")
        require(int(self.adb("shell", "getprop", "ro.build.version.sdk")) >= 29,
                "Android API 29 or later is required")
        require("arm64-v8a" in self.adb("shell", "getprop", "ro.product.cpu.abilist").split(","),
                "The connected device does not report ARM64")
        require(self.adb("shell", "getprop", "ro.kernel.qemu") != "1",
                "This suite requires a physical device")
        apk_path = self.adb("shell", "pm", "path", self.package)
        require(apk_path.startswith("package:"),
                "Install the VM2 Chromium APK on the device first")
        if apk:
            match = re.fullmatch(r"package:(/data/app/[A-Za-z0-9_=/~.-]+/base.apk)", apk_path)
            require(match is not None, "Expected an installed standalone Chromium APK")
            installed_digest = self.adb("shell", "sha256sum", match.group(1)).split()[0]
            digest = hashlib.sha256()
            with apk.open("rb") as source:
                for chunk in iter(lambda: source.read(1024 * 1024), b""):
                    digest.update(chunk)
            require(installed_digest == digest.hexdigest(),
                    "The installed APK differs from --apk")

    def start(self):
        self.adb("shell", "am", "start", "-W", "-a", "android.intent.action.MAIN",
                 "-c", "android.intent.category.LAUNCHER", "-p", self.package)
        self.check_first_run()

    def check_first_run(self):
        activity = self.adb("shell", "dumpsys", "activity", "activities")
        require(not any(self.package + "/" in line and "FirstRun" in line
                        for line in activity.splitlines()
                        if "ResumedActivity" in line or "mFocusedApp" in line),
                "Complete Chromium's first-run screen before testing extensions")

    def snapshot(self):
        self.adb("shell", "uiautomator", "dump", "--compressed", self.xml_path)
        xml = self.adb("exec-out", "cat", self.xml_path)
        return list(ElementTree.fromstring(xml).iter("node"))

    @staticmethod
    def bounds(node):
        bounds = re.fullmatch(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", node.get("bounds", ""))
        require(bounds is not None, "Native control has no valid bounds")
        return tuple(map(int, bounds.groups()))

    def tap(self, node):
        left, top, right, bottom = self.bounds(node)
        self.adb("shell", "input", "tap", str((left + right) // 2), str((top + bottom) // 2))

    def choose_download(self, filename, directory=False):
        entered_downloads = False
        entered_storage = False
        opened_roots = False
        opened_search = False
        searched = False
        search_attempts = 0
        scrolls = 0
        vendor_selected = False
        model = self.adb("shell", "getprop", "ro.product.model")
        download_labels = ("下载", "下载内容", "Download", "Downloads")

        def file_node():
            nonlocal entered_downloads, entered_storage, opened_roots, opened_search, searched
            nonlocal scrolls, search_attempts, vendor_selected
            nodes = self.snapshot()
            vendor = any(node.get("package") == "com.android.filemanager" for node in nodes)
            if vendor and vendor_selected:
                return next((node for node in nodes if node.get("resource-id", "").endswith(
                    "/bt_finish") and node.get("enabled") == "true"), None)
            item = next((node for node in nodes
                         if node.get("text") in (filename, Path(filename).stem)
                         and (vendor or node.get("resource-id", "").endswith("/title"))), None)
            if item is not None:
                if vendor and not directory:
                    self.tap(item)
                    vendor_selected = True
                    return None
                return item
            if vendor:
                if not entered_storage:
                    storage = next((node for node in nodes
                                    if node.get("text") in ("手机存储", "Phone storage")), None)
                    if storage is not None:
                        self.tap(storage)
                        entered_storage = True
                elif not entered_downloads:
                    downloads = next((node for node in nodes
                                      if node.get("text") in download_labels), None)
                    if downloads is not None:
                        self.tap(downloads)
                        entered_downloads = True
                return None
            if any(node.get("text") in download_labels and node.get("resource-id", "").endswith(
                    "/breadcrumb_text") for node in nodes):
                entered_downloads = True
            if entered_downloads:
                if not directory and not opened_search:
                    search = next((node for node in nodes if node.get("resource-id", "").endswith(
                        "/option_menu_search")), None)
                    if search is not None:
                        self.tap(search)
                        opened_search = True
                        return None
                if opened_search and not searched:
                    field = next((node for node in nodes if node.get("resource-id", "").endswith(
                        "/search_src_text")), None)
                    if field is not None:
                        token = re.search(r"[0-9]{12}", filename)
                        require(token is not None, "Missing the unique fixture search token")
                        digits = token.group()
                        if field.get("text") == digits:
                            self.adb("shell", "input", "keyevent", "KEYCODE_ENTER")
                            searched = True
                        elif field.get("focused") != "true":
                            self.tap(field)
                        else:
                            require(search_attempts < 3,
                                    "Android did not enter the complete fixture search token")
                            if search_attempts:
                                self.adb("shell", "input", "keyevent",
                                         "KEYCODE_MOVE_END", *(["KEYCODE_DEL"] * len(digits)))
                            self.adb("shell", "input", "keyevent",
                                     *(f"KEYCODE_{digit}" for digit in digits))
                            search_attempts += 1
                    return None
                listing = next((node for node in nodes if node.get("resource-id", "").endswith(
                    "/dir_list") and node.get("scrollable") == "true"), None)
                if listing is not None and scrolls < 8:
                    left, top, right, bottom = self.bounds(listing)
                    x = str((left + right) // 2)
                    self.adb("shell", "input", "swipe", x, str((top + bottom * 4) // 5),
                             x, str((top * 3 + bottom * 2) // 5), "350")
                    scrolls += 1
                    return None
                return None
            if not opened_roots:
                roots = next((node for node in nodes if node.get("content-desc")
                              in ("显示根目录", "Show roots", "Open navigation drawer")), None)
                if roots is not None:
                    self.tap(roots)
                    opened_roots = True
            else:
                storage = next((node for node in nodes if model and node.get("text") == model
                                and node.get("resource-id", "").endswith("/title")), None)
                if storage is not None and not entered_storage:
                    self.tap(storage)
                    entered_storage = True
                    return None
                downloads = next((node for node in nodes if node.get("text") in download_labels
                                  and node.get("resource-id", "").endswith("/title")), None)
                if downloads is not None:
                    self.tap(downloads)
                    entered_downloads = True
            return None

        try:
            self.tap(wait_for_node(file_node, "The native document picker could not find the "
                                  "generated fixture under Downloads", timeout=100))
            if directory:
                def use_folder():
                    return next((node for node in self.snapshot()
                                 if node.get("text") in ("使用此文件夹", "Use this folder")
                                 and node.get("enabled") == "true"), None)

                self.tap(wait_for_node(use_folder, "Android did not offer to grant the fixture directory"))

                def grant_folder():
                    nodes = self.snapshot()
                    if not any(filename in node.get("text", "") for node in nodes):
                        return None
                    return next((node for node in nodes if node.get("resource-id") ==
                                 "android:id/button1" and node.get("enabled") == "true"), None)

                self.tap(wait_for_node(grant_folder, "Android did not display the named folder grant"))
        except RuntimeError:
            self.close_picker()
            raise

    def picker_active(self):
        activities = self.adb("shell", "dumpsys", "activity", "activities")
        return any(("documentsui" in line or "com.android.filemanager/" in line)
                   and "ResumedActivity" in line for line in activities.splitlines())

    def close_picker(self):
        for _ in range(4):
            if not self.picker_active():
                return
            self.adb("shell", "input", "keyevent", "KEYCODE_BACK")

    def index_download(self, filename):
        require(re.fullmatch(r"[a-z0-9.-]+", filename), "Invalid fixture filename")
        self.adb("shell", "am", "broadcast", "-a",
                 "android.intent.action.MEDIA_SCANNER_SCAN_FILE", "-d",
                 f"file:///storage/emulated/0/Download/{filename}")
        wait_for(
            lambda: filename in self.adb(
                "shell", "content query --uri content://media/external_primary/file "
                f"""--projection _display_name --where "_display_name='{filename}'" """
            ),
            f"Android MediaStore did not index the {Path(filename).suffix} fixture",
        )

    def decide_permission(self, name, accept):
        button = "positive_button" if accept else "negative_button"

        def active_button():
            nodes = self.snapshot()
            if not any(name in node.get("text", "") for node in nodes):
                return None
            return next((node for node in nodes if node.get("resource-id", "").endswith(
                f"/{button}") and node.get("enabled") == "true"), None)

        self.tap(wait_for_node(active_button, "No Chromium native permission dialog for the "
                              "test extension", timeout=30))
        wait_for(lambda: active_button() is None, "Native permission dialog did not close")


class Inspector:
    def __init__(self, port, package, stack):
        self.origin = f"http://127.0.0.1:{port}"
        self.http = build_opener(ProxyHandler({}))
        def version():
            try:
                return self.request("/json/version")
            except OSError:
                return None

        info = wait_for(version, "Chromium DevTools socket did not become ready")
        require(info.get("Android-Package") == package,
                "The DevTools socket belongs to a different Android package")
        self.browser = stack.enter_context(Cdp(self.socket_url(info["webSocketDebuggerUrl"])))

    def request(self, path):
        with self.http.open(self.origin + path, timeout=5) as response:
            return json.load(response)

    def socket_url(self, url):
        path = urlsplit(url).path
        require(path.startswith("/devtools/"), "Unexpected DevTools endpoint")
        return self.origin.replace("http:", "ws:", 1) + path

    def open(self, stack, url):
        target = self.browser.call("Target.createTarget", url=url)["targetId"]
        stack.push(lambda error_type, *_: self.close_target(target, error_type))
        page = wait_for(lambda: next((entry for entry in self.request("/json/list")
                        if entry["id"] == target and entry.get("webSocketDebuggerUrl")), None),
                        "Could not attach to the new Chromium test tab", timeout=15)
        return stack.enter_context(Cdp(self.socket_url(page["webSocketDebuggerUrl"])))

    def close_target(self, target, error_type):
        try:
            self.browser.call("Target.closeTarget", targetId=target)
        except (OSError, RuntimeError):
            if error_type is None:
                raise


def download_server(directory, stack):
    class LoopbackHandler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(directory), **kwargs)

        def log_message(self, _format, *_args):
            pass

        def package_request(self):
            return re.fullmatch(r"/vanta-mv3-[a-z0-9-]+\.(?:zip|crx)", self.path)

        def guess_type(self, path):
            if path.endswith(".crx"):
                return "application/x-chrome-extension"
            if path.endswith(".zip"):
                return "application/zip"
            return super().guess_type(path)

        def do_GET(self):
            if self.package_request():
                super().do_GET()
            else:
                self.send_error(404)

        def do_HEAD(self):
            if self.package_request():
                super().do_HEAD()
            else:
                self.send_error(404)

        def end_headers(self):
            if self.package_request():
                self.send_header("Content-Disposition", f'attachment; filename="{self.path[1:]}"')
            super().end_headers()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), LoopbackHandler)
    stack.callback(server.server_close)
    stack.callback(server.shutdown)
    Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def find_extension(page, name):
    return page.read("""(async () => {
      const extensions = await chrome.developerPrivate.getExtensionsInfo({includeDisabled: true});
      return extensions.find(extension => extension.name === """ + json.dumps(name) + """) || null;
    })()""")


def release_extension(page, extension_id, name):
    item = find_extension(page, name)
    if item is not None:
        require(item["id"] == extension_id, "Refusing to remove a different extension")
        page.read(f"chrome.management.uninstall({json.dumps(extension_id)},"
                  "{showConfirmDialog: false})", gesture=True)
        require(find_extension(page, name) is None, "Temporary extension was not removed")


def extension_enabled(page, extension_id):
    return page.read(f"chrome.management.get({json.dumps(extension_id)}).then(item => item.enabled)")


def set_extension_enabled(page, extension_id, enabled):
    page.read(f"chrome.management.setEnabled({json.dumps(extension_id)}, {json.dumps(enabled)})",
              gesture=True)
    require(extension_enabled(page, extension_id) is enabled,
            "Chromium did not apply the extension enablement preference")


def ensure_download(page, port, path):
    page.read(f"""(() => {{
      const anchor = document.createElement('a');
      anchor.href = {json.dumps(f"http://127.0.0.1:{port}/{path.name}")};
      anchor.download = {json.dumps(path.name)};
      document.body.append(anchor);
      anchor.click();
      anchor.remove();
      return true;
    }})()""", gesture=True)


def read_worker(browser, extension_id, nonce=None):
    url = f"chrome-extension://{extension_id}/probe.html"
    if nonce is not None:
        url += "?" + urlencode({"nonce": nonce})
    with ExitStack() as tabs:
        page = browser.open(tabs, url)
        result = wait_for(lambda: page.read("document.body?.dataset.result"),
                          "MV3 service worker did not answer", timeout=15)
        require(result == "pass", "MV3 service worker did not round-trip storage.local")
        return page.read("document.body.dataset.previous")


def open_picker(page, control_id):
    # Return to DevTools before Android hands focus to the document picker.
    control = json.dumps("#" + control_id)
    require(page.read(f"""(() => {{
      const control = ({TOOLBAR})?.querySelector({control});
      if (!control) return false;
      setTimeout(() => control.click(), 150);
      return true;
    }})()""", gesture=True), f"The Android {control_id} control is unavailable")


def install_fixture(device, page, stack, port, name, fixture, accept,
                    expected_id=None, download=True, retain=False):
    if download:
        ensure_download(page, port, fixture)
        wait_for(
            lambda: device.adb("shell",
                               f"test -f /sdcard/Download/{fixture.name} && echo ready || true")
            == "ready",
            f"Chromium did not download the {fixture.suffix} fixture into Android Downloads",
            timeout=30,
        )
        print(f"PASS Chromium downloaded the {fixture.suffix} fixture into Android Downloads",
              flush=True)
        device.index_download(fixture.name)
    require(find_extension(page, name) is None, "Test extension is already registered")
    open_picker(page, "importPackage")
    device.choose_download(fixture.name)
    wait_for(lambda: not device.picker_active(), "The Android picker did not return the selected file")
    print(f"PASS Android document picker selected the generated {fixture.suffix} fixture", flush=True)
    device.decide_permission(name, accept)
    if not accept:
        require(find_extension(page, name) is None, "Rejected extension was registered")
        print("PASS native ZIP permission cancellation leaves the Profile registry unchanged")
        return None

    item = wait_for(lambda: find_extension(page, name),
                    "Approved package did not join the current Profile registry", timeout=30)
    extension_id = item["id"]
    require(re.fullmatch(r"[a-p]{32}", extension_id), "Invalid Chromium extension ID")
    if not retain:
        stack.callback(release_extension, page, extension_id, name)
    if expected_id:
        require(extension_id == expected_id, "CRX registry ID differs from its signing key")
    return extension_id


def install_unpacked(device, browser, page, stack, workspace):
    token = f"{secrets.randbelow(10**12):012d}"
    name = f"Vanta MV3 {token} unpacked"
    folder = workspace / f"vanta-mv3-{token}-unpacked"
    folder.mkdir()
    with zipfile.ZipFile(io.BytesIO(extension_zip(name))) as archive:
        archive.extractall(folder)
    remote = f"/sdcard/Download/{folder.name}"
    device.adb("shell", "mkdir", remote)
    stack.callback(device.adb, "shell", "rm", "-rf", remote)
    for path in folder.iterdir():
        device.adb("push", str(path), f"{remote}/{path.name}")
    require(find_extension(page, name) is None, "Unpacked fixture is already registered")
    open_picker(page, "loadUnpacked")
    device.choose_download(folder.name, directory=True)
    item = wait_for(lambda: find_extension(page, name),
                    "The selected directory did not join the current Profile registry", timeout=30)
    extension_id = item["id"]
    stack.callback(release_extension, page, extension_id, name)
    require(read_worker(browser, extension_id, token) == "",
            "Newly loaded unpacked extension inherited stored data")
    print("PASS Android unpacked directory grant, Profile registry and MV3 worker storage")


@contextmanager
def management_page(port, package, profile_suffix=None):
    with ExitStack() as stack:
        browser = Inspector(port, package, stack)
        if profile_suffix:
            with ExitStack() as version_stack:
                version = browser.open(version_stack, "chrome://version/")
                wait_for(lambda: version.read(
                    "document.querySelector('#profile_path')?.textContent?.trim()?.endsWith("
                    + json.dumps(profile_suffix) + ")"),
                    "Chromium did not report the expected active Profile path")
        page = browser.open(stack, EXTENSIONS)
        wait_for(lambda: page.read(
            f"typeof chrome.developerPrivate === 'object' && !!({TOOLBAR})?.querySelector('#devMode')"),
                 "The device did not open the Chromium Extensions WebUI")
        original_dev_mode = page.read(
            "chrome.developerPrivate.getProfileConfiguration().then(p => p.inDeveloperMode)")
        if not original_dev_mode:
            page.click(f"{TOOLBAR}.querySelector('#devMode')")
            def restore_dev_mode(error_type, *_):
                try:
                    page.read("chrome.developerPrivate.updateProfileConfiguration("
                              "{inDeveloperMode: false})")
                except (OSError, RuntimeError):
                    if error_type is None:
                        raise

            stack.push(restore_dev_mode)
        wait_for(lambda: page.read(f"""(() => {{
          const toolbar = {TOOLBAR};
          const button = toolbar?.querySelector('#importPackage');
          return toolbar?.querySelector('#devDrawer')?.hasAttribute('expanded') &&
                 !!button?.getClientRects().length;
        }})()"""), "The running APK does not expose the Android package import control")
        yield browser, page, stack


def install_matrix(device, browser, page, stack, port, fixtures, retain_crx):
    open_picker(page, "importPackage")
    wait_for(device.picker_active, "Chromium did not open the Android package chooser")
    device.close_picker()
    wait_for(lambda: not device.picker_active(), "Android did not close the cancelled package chooser")
    require(find_extension(page, fixtures[0][1]) is None,
            "Cancelling the Android package chooser registered an extension")
    print("PASS Android package chooser cancellation leaves Chromium running")
    nonce = None
    for kind, name, path, expected_id in fixtures:
        extension_id = install_fixture(
            device, page, stack, port, name, path, kind != "decline", expected_id,
            download=not retain_crx, retain=retain_crx and kind == "crx",
        )
        if extension_id:
            mark = secrets.token_hex(16)
            require(read_worker(browser, extension_id, mark) == "",
                    "A newly installed extension unexpectedly had stored data")
            print(f"PASS {path.suffix[1:].upper()} native approval, Profile registry and MV3 worker storage")
            if kind == "crx":
                nonce = mark
    install_unpacked(device, browser, page, stack, fixtures[0][2].parent)
    return nonce


def protected_install_matrix(device, debug_port, proxy_port, fixtures):
    # The instrumentation host performs the same signed ContentProvider and
    # protected Activity handoff as a profile selected in the Kotlin host.
    lease_active = False

    def activate(label):
        nonlocal lease_active
        scope = device.select_profile(label, proxy_port)
        lease_active = True
        device.check_first_run()
        return scope

    def profile_suffix(scope):
        return f"/app_vanta_{scope}/Default"

    _, name, path, extension_id = fixtures[-1]
    require(extension_id is not None, "The final fixture must be the signed CRX")
    scope_a = None
    cleanup_a = False
    try:
        scope_a = activate("a")
        cleanup_a = True
        with management_page(debug_port, device.package, profile_suffix(scope_a)) as session:
            browser, page, stack = session
            marker_a = install_matrix(device, browser, page, stack, proxy_port,
                                      fixtures, retain_crx=True)
            require(marker_a is not None, "Profile A did not persist its test value")
            set_extension_enabled(page, extension_id, False)

        scope_b = activate("b")
        require(scope_b != scope_a, "Both protected handoffs returned the same Profile")
        with management_page(debug_port, device.package, profile_suffix(scope_b)) as session:
            browser, page, stack = session
            require(find_extension(page, name) is None, "Profile B inherited Profile A's registry")
            installed = install_fixture(device, page, stack, proxy_port, name, path,
                                        True, extension_id, download=False)
            require(installed == extension_id, "Profile B did not install the same signed CRX")
            require(extension_enabled(page, extension_id),
                    "Profile B inherited Profile A's disabled preference")
            marker_b = secrets.token_hex(16)
            require(read_worker(browser, extension_id, marker_b) == "",
                    "Profile B inherited Profile A's storage.local")
            require(read_worker(browser, extension_id) == marker_b,
                    "Profile B did not persist its independent value")

        require(activate("a") == scope_a, "Returning to Profile A changed its scope")
        with management_page(debug_port, device.package, profile_suffix(scope_a)) as session:
            browser, page, _ = session
            item = find_extension(page, name)
            require(item is not None and item["id"] == extension_id,
                    "Profile A lost its original extension registry entry")
            require(extension_enabled(page, extension_id) is False,
                    "Profile A lost its own disabled preference")
            set_extension_enabled(page, extension_id, True)
            require(read_worker(browser, extension_id) == marker_a,
                    "Profile A did not retain its original storage.local value")
            release_extension(page, extension_id, name)
            cleanup_a = False
        print("PASS protected A→B→A: same signed extension, separate Registry, Prefs and worker storage")
    finally:
        try:
            if cleanup_a:
                require(activate("a") == scope_a, "Cannot recover test Profile A for cleanup")
                with management_page(debug_port, device.package, profile_suffix(scope_a)) as session:
                    release_extension(session[1], extension_id, name)
        finally:
            if lease_active:
                device.select_profile("stop", proxy_port)


def install(apk, package, devtools_socket, expected_profile_suffix, verify_profile_isolation):
    require(re.fullmatch(r"[a-zA-Z0-9_.-]+", devtools_socket),
            "Invalid Android DevTools socket name")
    if verify_profile_isolation:
        require(package == ACCEPTANCE_PACKAGE, "Protected checks require the side-by-side package")
        require(expected_profile_suffix is None, "Protected tests use instrumentation scope receipts")
    device = Device(package)
    device.check(apk)
    device.start()
    # Digits survive the device's input method when searching the native picker.
    session = f"{secrets.randbelow(10**12):012d}"
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vanta-mv3-")))
        port = download_server(directory, stack)
        device.adb("reverse", "--no-rebind", f"tcp:{port}", f"tcp:{port}")
        stack.callback(device.adb, "reverse", "--remove", f"tcp:{port}")
        stack.callback(device.adb, "shell", "rm", "-f", device.xml_path)
        debug_peer = device.adb("forward", "tcp:0", f"localabstract:{devtools_socket}")
        require(debug_peer.isdecimal(), "ADB did not assign a local DevTools port")
        stack.callback(device.adb, "forward", "--remove", f"tcp:{debug_peer}")

        fixtures = []
        for kind in ("decline", "zip", "crx"):
            name = f"Vanta MV3 {session} {kind}"
            contents = extension_zip(name)
            expected_id = None
            suffix = "zip"
            if kind == "crx":
                contents, expected_id = signed_crx(contents, directory)
                suffix = "crx"
            path = directory / f"vanta-mv3-{session}-{kind}.{suffix}"
            path.write_bytes(contents)
            remote = f"/sdcard/Download/{path.name}"
            stack.callback(device.adb, "shell", "rm", "-f", remote)
            if verify_profile_isolation:
                device.adb("push", str(path), remote)
                device.index_download(path.name)
            fixtures.append((kind, name, path, expected_id))

        if verify_profile_isolation:
            protected_install_matrix(device, int(debug_peer), port, fixtures)
        else:
            with management_page(int(debug_peer), package, expected_profile_suffix) as profile:
                browser, page, cleanup = profile
                install_matrix(device, browser, page, cleanup, port, fixtures, retain_crx=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=("preflight", "install"), required=True)
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--generated-flags", type=Path)
    parser.add_argument("--package", default=DEFAULT_PACKAGE)
    parser.add_argument("--devtools-socket", default="chrome_devtools_remote")
    parser.add_argument("--expected-profile-suffix")
    parser.add_argument("--verify-profile-isolation", action="store_true")
    args = parser.parse_args()
    try:
        if args.suite == "preflight":
            preflight(args.apk, args.generated_flags)
        else:
            install(args.apk, args.package, args.devtools_socket, args.expected_profile_suffix,
                    args.verify_profile_isolation)
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired, zipfile.BadZipFile) as error:
        parser.exit(1, f"Android extension verification failed: {error}\n")


if __name__ == "__main__":
    main()
