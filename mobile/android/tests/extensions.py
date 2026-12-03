#!/usr/bin/env python3
"""Verify the Android Chromium package and native MV3 installation on a device."""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import re
import secrets
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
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
ACCEPTANCE_TEST_CLASS = "io.vanta.browser.ChromiumProfileAcceptance"
PROFILE_TEST_RUNNER = "io.vanta.browser.test/androidx.test.runner.AndroidJUnitRunner"
TOOLBAR = """document.querySelector('extensions-manager')?.shadowRoot
    ?.querySelector('extensions-toolbar')?.shadowRoot"""
EXTENSIONS = "chrome://extensions/"
STORE_HOST = "chromewebstore.google.com"
STORE_ORIGINS = {STORE_HOST, "chromewebstore.googleapis.com", "clients2.google.com",
                 "clients2.googleusercontent.com", "update.googleapis.com", "www.gstatic.com",
                 "ssl.gstatic.com", "fonts.gstatic.com", "lh3.googleusercontent.com"}
FIXTURE_PREFIX = "0000-vanta-mv3"
WORKER_JS = """
const instance = crypto.randomUUID();
chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (sender.id !== chrome.runtime.id ||
      (!message.observe && typeof message.nonce !== "string")) {
    return false;
  }
  chrome.storage.local.get("nonce").then(async ({nonce}) => {
    if (message.observe) {
      respond({worker: self instanceof ServiceWorkerGlobalScope, previous: nonce ?? "", instance});
      return;
    }
    await chrome.storage.local.set({nonce: message.nonce});
    const stored = await chrome.storage.local.get("nonce");
    respond({worker: self instanceof ServiceWorkerGlobalScope,
             nonce: stored.nonce, previous: nonce ?? "", instance});
  }).catch(() => respond({error: true}));
  return true;
});
"""
POPUP_JS = """
Promise.all([chrome.tabs.query({active: true, currentWindow: true}), chrome.windows.getCurrent()])
  .then(async ([[tab], browserWindow]) => {
    if (tab?.windowId !== browserWindow.id || !tab.url?.endsWith('/tab-content')) return;
    const content = await chrome.tabs.sendMessage(tab.id, 'popup-check');
    if (content !== 'filled') return;
    document.querySelector('#save').hidden = false;
    document.querySelector('#save').onclick = async () => {
      await chrome.storage.local.set({popup: true});
      window.close();
    };
  });
"""

TAB_CHECK_JS = """
async ({origin, foreignUrl}) => {
  const current = await chrome.windows.getCurrent({populate: true});
  const windows = await chrome.windows.getAll();
  if (!windows.some(window => window.id === current.id) || current.incognito ||
      current.tabs.some(tab => tab.url === foreignUrl)) throw Error('Profile window mismatch');
  const events = {created: [], activated: [], updated: [], removed: []};
  const listeners = [
    [chrome.tabs.onCreated, tab => events.created.push([tab.id, tab.windowId])],
    [chrome.tabs.onActivated, info => events.activated.push([info.tabId, info.windowId])],
    [chrome.tabs.onUpdated, (id, change, tab) => events.updated.push([id, tab.windowId, change.url])],
    [chrome.tabs.onRemoved, (id, info) => events.removed.push([id, info.windowId])],
  ];
  for (const [event, listener] of listeners) event.addListener(listener);
  const wait = async predicate => {
    for (let retry = 0; retry < 60; retry++) {
      if (predicate()) return;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    throw Error('Missing tabs event');
  };
  const scenario = `${origin}/tab-content`;
  let created;
  try {
    created = await chrome.tabs.create({url: `${origin}/tab-start`, active: false});
    const id = created.id;
    await chrome.tabs.update(id, {url: scenario, active: true});
    const [active] = await chrome.tabs.query({active: true, windowId: current.id});
    if (active?.id !== id) throw Error('Wrong active tab');
    await wait(() => events.created.some(([tab, win]) => tab === id && win === current.id));
    await wait(() => events.activated.some(([tab, win]) => tab === id && win === current.id));
    await wait(() => events.updated.some(([tab, win, url]) => tab === id && win === current.id && url === scenario));
    await chrome.tabs.remove(id);
    await wait(() => events.removed.some(([tab, win]) => tab === id && win === current.id));
    created = null;
    return current.id;
  } finally {
    for (const [event, listener] of listeners) event.removeListener(listener);
    if (created) await chrome.tabs.remove(created.id).catch(() => {});
  }
}
"""
PROBE_JS = """
const nonce = new URL(location.href).searchParams.get("nonce");
chrome.runtime.sendMessage(nonce ? {nonce} : {observe: true}).then(async (reply) => {
  const stored = await chrome.storage.local.get("nonce");
  document.body.dataset.previous = reply?.previous ?? "";
  document.body.dataset.instance = reply?.instance ?? "";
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


def extension_zip(name, tabs_popup=False):
    manifest = {
        "manifest_version": 3,
        "name": name,
        "version": "0.0.1",
        "permissions": ["storage"],
        "background": {"service_worker": "worker.js"},
        "action": {"default_popup": "probe.html"},
    }
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as archive:
        if tabs_popup:
            manifest["permissions"] += ["tabs", "activeTab", "declarativeNetRequest"]
            manifest["host_permissions"] = ["http://127.0.0.1/*"]
            manifest["action"]["default_popup"] = "popup.html"
            manifest["content_scripts"] = [{"matches": ["http://127.0.0.1/*"],
                                            "js": ["content.js"]}]
            manifest["declarative_net_request"] = {"rule_resources": [
                {"id": "local", "enabled": True, "path": "rules.json"}]}
            archive.writestr("rules.json", json.dumps([{
                "id": 1, "priority": 1, "action": {"type": "block"},
                "condition": {"urlFilter": "/vanta-test-denied|", "resourceTypes": ["main_frame"],
                              "requestDomains": ["127.0.0.1"]},
            }]))
            archive.writestr("content.js", """
const field = document.querySelector('#fixture');
if (field) field.value = 'filled';
chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (message === 'popup-check') respond(field?.value);
});
""")
            archive.writestr("popup.html", '<!doctype html><meta charset="utf-8">'
                             '<script defer src="popup.js"></script>'
                             '<button id="save" hidden>Save Vanta popup value</button>')
            archive.writestr("popup.js", POPUP_JS)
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
        result = subprocess.run(["adb", *Device.target(), *args], timeout=timeout,
                                capture_output=True, text=True)
        if result.returncode:
            operation = args[0]
            if operation == "shell":
                operation = " ".join((args[1].split()[0], *args[2:3]))
            detail = (result.stderr.strip() or result.stdout.strip()).splitlines()
            if operation in ("am start", "input keyevent", "dumpsys activity") and detail:
                operation += f" ({detail[0]})"
            raise RuntimeError(f"ADB {operation} failed")
        return result.stdout.strip()

    @staticmethod
    def target():
        serial = os.environ.get("ANDROID_SERIAL")
        return ["-s", serial] if serial else ["-d"]

    def select_profile(self, label, proxy_port):
        command = [
            "adb", *self.target(), "shell", "am", "instrument", "-w", "-r",
            "-e", "class", ACCEPTANCE_TEST_CLASS + "#selectThroughHost",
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

    def stop_test_profile(self, proxy_port):
        self.start()
        def browser_pid():
            return self.adb("shell", f"pidof {self.package} || true")

        old_pid = browser_pid()
        self.select_profile("stop", proxy_port)
        if old_pid:
            wait_for(lambda: browser_pid() != old_pid, "The protected Chromium process did not stop")

    def check_first_run(self):
        activity = self.adb("shell", "dumpsys", "activity", "activities")
        require(not any(self.package + "/" in line and "FirstRun" in line
                        for line in activity.splitlines()
                        if "ResumedActivity" in line or "mFocusedApp" in line),
                "Complete Chromium's first-run screen before testing extensions")

    def in_foreground(self):
        activities = self.adb("shell", "dumpsys", "activity", "activities")
        return any("topResumedActivity=" in line and f" {self.package}/" in line
                   for line in activities.splitlines())

    def ensure_foreground(self):
        if not self.in_foreground():
            self.start()
        wait_for(self.in_foreground, "The Chromium test Activity did not enter the foreground")

    def snapshot(self):
        def read_snapshot():
            try:
                self.adb("shell", f"rm -f {self.xml_path} && uiautomator dump --compressed {self.xml_path}",
                         timeout=12)
                xml = self.adb("exec-out", "cat", self.xml_path)
                return list(ElementTree.fromstring(xml).iter("node"))
            except (RuntimeError, subprocess.TimeoutExpired, ElementTree.ParseError):
                # Window and dialog transitions can leave UiAutomation without
                # a ready root for one capture. Always retry a fresh snapshot.
                return None

        return wait_for(read_snapshot, "Android accessibility did not return a fresh UI snapshot", timeout=18)

    @staticmethod
    def bounds(node):
        bounds = re.fullmatch(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", node.get("bounds", ""))
        require(bounds is not None, "Native control has no valid bounds")
        return tuple(map(int, bounds.groups()))

    def tap(self, node):
        left, top, right, bottom = self.bounds(node)
        self.adb("shell", "input", "tap", str((left + right) // 2), str((top + bottom) // 2))

    def scroll(self, node):
        left, top, right, bottom = self.bounds(node)
        x = str((left + right) // 2)
        self.adb("shell", "input", "swipe", x, str((top + bottom * 4) // 5),
                 x, str((top * 3 + bottom * 2) // 5), "350")

    def control(self, resource=None, text=None):
        return next((node for node in self.snapshot() if node.get("package") == self.package
                     and node.get("enabled") == "true"
                     and (resource is None or node.get("resource-id", "").endswith("/" + resource))
                     and (text is None or node.get("text") in text)), None)

    def open_extensions_menu(self):
        menu = self.control("extensions_menu_button")
        if menu is not None:
            self.tap(menu)
            return
        self.tap(wait_for_node(lambda: self.control("menu_button"), "Missing Chromium app menu"))
        direct = ("extensions_menu_menu_id",)
        groups = ("extensions_parent_menu_id", *direct)

        def entry(ids):
            return next((node for node in self.snapshot()
                         if node.get("package") == self.package
                         and node.get("resource-id", "").rsplit("/", 1)[-1] in ids
                         and node.get("enabled") == "true"), None)

        item = wait_for_node(lambda: entry(groups), "Missing Extensions entry in the Chromium app menu")
        self.tap(item)
        if item.get("resource-id", "").endswith("/extensions_parent_menu_id"):
            self.tap(wait_for_node(lambda: entry(direct), "Missing the Chromium extensions submenu"))

    def choose_fixture(self, filename, directory=False):
        entered_downloads = False
        entered_storage = False
        in_internal_root = False
        opened_roots = False
        opened_search = False
        searched = False
        search_attempts = 0
        scrolls = 0
        vendor_selected = False
        model = self.adb("shell", "getprop", "ro.product.model")
        folder_labels = (("文档", "Documents") if directory
                         else ("下载", "下载内容", "Download", "Downloads"))

        def scroll_listing(nodes):
            nonlocal scrolls
            listing = next((node for node in nodes if node.get("resource-id", "").endswith(
                "/dir_list") and node.get("scrollable") == "true"), None)
            if listing is None or scrolls >= 8:
                return
            self.scroll(listing)
            scrolls += 1

        def file_node():
            nonlocal entered_downloads, entered_storage, in_internal_root, opened_roots, opened_search, searched
            nonlocal scrolls, search_attempts, vendor_selected
            nodes = self.snapshot()
            vendor = any(node.get("package") == "com.android.filemanager" for node in nodes)
            if vendor and vendor_selected:
                return next((node for node in nodes if node.get("resource-id", "").endswith(
                    "/bt_finish") and node.get("enabled") == "true"), None)
            item = next((node for node in nodes
                         if node.get("text") in (filename, Path(filename).stem)
                         and (vendor or "documentsui" in node.get("package", ""))), None)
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
                    folder = next((node for node in nodes
                                   if node.get("text") in folder_labels), None)
                    if folder is not None:
                        self.tap(folder)
                        entered_downloads = True
                return None
            breadcrumb_nodes = [node for node in nodes
                                if node.get("resource-id", "").endswith("/breadcrumb_text")]
            breadcrumbs = [node.get("text") for node in breadcrumb_nodes]
            field = next((node for node in nodes if node.get("resource-id", "").endswith(
                         "/search_src_text")), None)
            if not directory and field is not None:
                # Some DocumentsUI builds reopen the previous search between imports.
                opened_search = True
                entered_downloads = True
            elif any(label in breadcrumbs for label in folder_labels):
                entered_downloads = True
            elif breadcrumbs[:1] == [model] and len(breadcrumbs) > 1:
                # The system picker can restore a different folder from the
                # previous request, with only the root breadcrumb as navigation.
                self.tap(breadcrumb_nodes[0])
                return None
            elif not entered_downloads and (in_internal_root or breadcrumbs == [model]):
                # Enter the fixture's directory in internal storage. The Downloads
                # provider can filter out directories staged through ADB.
                in_internal_root = True
                folder = next((node for node in nodes if node.get("text") in folder_labels
                               and node.get("resource-id", "").endswith("/title")), None)
                if folder is not None:
                    self.tap(folder)
                    entered_downloads = True
                    scrolls = 0
                else:
                    scroll_listing(nodes)
                return None
            if entered_downloads:
                if not directory and not opened_search:
                    search = next((node for node in nodes if node.get("resource-id", "").endswith(
                        "/option_menu_search")), None)
                    if search is not None:
                        self.tap(search)
                        opened_search = True
                        return None
                if opened_search and not searched:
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
                            require(search_attempts < 4,
                                    "Android did not enter the complete fixture search token")
                            previous = field.get("text", "")
                            if previous.isdigit():
                                self.adb("shell", "input", "keyevent",
                                         "KEYCODE_MOVE_END", *(["KEYCODE_DEL"] * len(previous)))
                            if self.adb("shell", "pm path io.vanta.browser.test 2>/dev/null || true"):
                                entered = self.adb(
                                    "shell", "am", "instrument", "-w", "-r", "-e", "class",
                                    ACCEPTANCE_TEST_CLASS + "#enterDocumentSearchQuery",
                                    "-e", "vantaQuery", digits, PROFILE_TEST_RUNNER, timeout=18)
                                require("OK (1 test)" in entered,
                                        "Android accessibility could not set the picker search query")
                            else:
                                self.adb("shell", "input", "text", digits)
                            search_attempts += 1
                    return None
                scroll_listing(nodes)
                return None
            if not opened_roots:
                roots = next((node for node in nodes if node.get("content-desc")
                              in ("显示根目录", "Show roots", "Open navigation drawer")), None)
                if roots is not None:
                    self.tap(roots)
                    opened_roots = True
            else:
                storage = next((node for node in nodes if node.get("text") in (
                                model, "内部存储空间", "内部存储", "Internal storage")
                                and node.get("resource-id", "").endswith("/title")), None)
                if storage is not None and not entered_storage:
                    self.tap(storage)
                    entered_storage = True
                    return None
                if not directory:
                    downloads = next((node for node in nodes if node.get("text") in folder_labels
                                      and node.get("resource-id", "").endswith("/title")), None)
                    if downloads is not None:
                        self.tap(downloads)
                        entered_downloads = True
            return None

        try:
            self.tap(wait_for_node(file_node, "The native document picker could not find the "
                                  "generated fixture", timeout=100))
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

    def stage_fixture(self, path, stack):
        require(re.fullmatch(rf"{FIXTURE_PREFIX}-[0-9]{{12}}-[a-z]+\.(crx|zip)", path.name),
                "Invalid local fixture name")
        remote = f"/sdcard/Download/{path.name}"
        stack.callback(self.adb, "shell", "rm", "-f", remote)
        self.adb("push", str(path), remote)
        self.index_download(path.name)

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

    def decide_permission(self, name, accept, *, approval_delay=0):
        def dialog():
            nodes = self.snapshot()
            if not any(name in node.get("text", "") for node in nodes):
                return {}
            return {node.get("resource-id", "").rsplit("/", 1)[-1]: node for node in nodes
                    if node.get("package") == self.package and node.get("enabled") == "true"}

        def permission_buttons():
            buttons = dialog()
            return buttons if {"positive_button", "negative_button"} <= buttons.keys() else None

        buttons = wait_for(permission_buttons, "No Chromium native permission dialog for the "
                           "test extension", timeout=30)
        if approval_delay:
            time.sleep(approval_delay)
            buttons = wait_for(permission_buttons, "The ZIP permission dialog closed before approval")
        full_access = buttons.get("site_access_always_all_sites")
        if accept and full_access is not None and full_access.get("checked") != "true":
            self.tap(full_access)
            buttons = wait_for(permission_buttons, "Native permissions disappeared before confirmation")
        self.tap(buttons["positive_button" if accept else "negative_button"])

        def dismissed():
            current = dialog()
            if "negative_button" in current:
                return False
            # Signed installs can immediately replace the permission prompt with
            # a separate acknowledgment. It has the fixture name and one button.
            acknowledgment = current.get("positive_button")
            if acknowledgment is not None and accept:
                self.tap(acknowledgment)
                return False
            return acknowledgment is None

        wait_for(dismissed, "Native extension dialog did not close", timeout=20)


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


def download_server(directory, stack, relay_store=False):
    class LoopbackHandler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(directory), **kwargs)

        def log_message(self, _format, *_args):
            pass

        def package_request(self):
            return re.fullmatch(rf"/{FIXTURE_PREFIX}-[a-z0-9-]+\.(?:zip|crx)", self.path)

        def guess_type(self, path):
            if path.endswith("-private.crx"):
                return "application/octet-stream"
            if path.endswith(".crx"):
                return "application/x-chrome-extension"
            if path.endswith(".zip"):
                return "application/zip"
            return super().guess_type(path)

        def do_GET(self):
            if self.package_request():
                super().do_GET()
            elif re.fullmatch(rf"/library/{FIXTURE_PREFIX}-[0-9]{{12}}-private\.crx", self.path):
                package = self.path.rsplit("/", 1)[-1]
                if not (directory / package).is_file():
                    self.send_error(404)
                    return
                digest = hashlib.sha256((directory / package).read_bytes()).hexdigest()
                self.write_page(f'<a id="package" href="/{package}">Download CRX</a>'
                                f'<code id="digest">{digest}</code>')
            elif urlsplit(self.path).path in ("/tab-start", "/tab-content", "/vanta-test-denied"):
                self.write_page('<title>Vanta tab fixture</title><input id="fixture">')
            else:
                self.send_error(404)

        def write_page(self, markup):
            body = ('<!doctype html><meta charset="utf-8">'
                    '<meta name="viewport" content="width=device-width, initial-scale=1">' + markup).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_HEAD(self):
            if self.package_request():
                super().do_HEAD()
            else:
                self.send_error(404)

        def do_CONNECT(self):
            host, _, port = self.path.rpartition(":")
            if not relay_store or port != "443" or host not in STORE_ORIGINS:
                self.send_error(403)
                return
            try:
                upstream = socket.create_connection((host, 443), timeout=10)
            except OSError:
                self.send_error(502)
                return
            # The protected fixture uses the host's egress. Chromium retains
            # end-to-end TLS, including certificate checks and store identity.
            with upstream:
                self.send_response(200)
                self.end_headers()
                channels = {self.connection: upstream, upstream: self.connection}
                try:
                    while True:
                        readable, _, _ = select.select(list(channels), [], [], 20)
                        if not readable:
                            return
                        for source in readable:
                            data = source.recv(64 * 1024)
                            if not data:
                                return
                            channels[source].sendall(data)
                except OSError:
                    return

        def end_headers(self):
            if self.package_request():
                self.send_header("Content-Disposition", f'attachment; filename="{self.path[1:]}"')
            super().end_headers()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), LoopbackHandler)
    stack.callback(server.server_close)
    stack.callback(server.shutdown)
    Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def find_extension(page, name=None, *, extension_id=None):
    field, value = ("id", extension_id) if extension_id is not None else ("name", name)
    return page.read(f"""(async () => {{
      const extensions = await chrome.developerPrivate.getExtensionsInfo({{includeDisabled: true}});
      return extensions.find(extension => extension.{field} === {json.dumps(value)}) || null;
    }})()""")


def release_extension(device, page, extension_id, name):
    item = find_extension(page, extension_id=extension_id)
    if item is not None:
        require(item["name"] == name, "Refusing to remove a different extension")
        device.ensure_foreground()
        page.call("Page.bringToFront")
        page.call("Page.navigate", url=f"{EXTENSIONS}?id={extension_id}")
        remove = ("document.querySelector('extensions-manager')?.shadowRoot"
                  "?.querySelector('extensions-detail-view')?.shadowRoot?.querySelector('#remove-extension')")
        wait_for(lambda: page.read(f"Boolean(({remove})?.getClientRects().length)"),
                 "Chromium did not show the fixture's extension removal control")
        page.read(f"""(() => {{
          const button = {remove};
          setTimeout(() => button.click(), 150);
        }})()""", gesture=True)
        device.decide_permission(name, accept=True)
        wait_for(lambda: find_extension(page, extension_id=extension_id) is None,
                 "Temporary extension was not removed")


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


def wait_for_download(device, path):
    remote = f"/sdcard/Download/{path.name}"
    digest = hashlib.sha256(path.read_bytes()).hexdigest()

    def downloaded():
        return device.adb("shell", f"sha256sum {remote} 2>/dev/null || true").split()[:1] == [digest]

    wait_for(downloaded, f"Chromium did not deliver the exact {path.suffix} package to Downloads", timeout=35)
    device.index_download(path.name)


def worker_receipt(browser, extension_id, nonce=None):
    url = f"chrome-extension://{extension_id}/probe.html"
    if nonce is not None:
        url += "?" + urlencode({"nonce": nonce})
    with ExitStack() as tabs:
        page = browser.open(tabs, url)
        result = wait_for(lambda: page.read("document.body?.dataset.result"),
                          "MV3 service worker did not answer", timeout=15)
        require(result == "pass", "MV3 service worker did not round-trip storage.local")
        return page.read("({...document.body.dataset})")


def read_worker(browser, extension_id, nonce=None):
    return worker_receipt(browser, extension_id, nonce)["previous"]


def open_picker(page, control_id):
    page.call("Page.bringToFront")
    # Return to DevTools before Android hands focus to the document picker.
    control = json.dumps("#" + control_id)
    require(page.read(f"""(() => {{
      const toolbar = ({TOOLBAR});
      const control = toolbar?.querySelector({control});
      if (!control) return false;
      if ({control} === '#importPackage') {{
        const service = toolbar.host.delegate;
        const original = service.importPackage;
        globalThis.vantaImportResult = null;
        service.importPackage = function() {{
          service.importPackage = original;
          const result = original.call(this);
          result.then(() => {{ globalThis.vantaImportResult = {{ok: true}}; }},
              error => {{ globalThis.vantaImportResult = {{ok: false, message: error.message}}; }});
          return result;
        }};
      }}
      setTimeout(() => control.click(), 150);
      return true;
    }})()""", gesture=True), f"The Android {control_id} control is unavailable")


def install_fixture(device, page, stack, port, name, fixture, accept,
                    expected_id=None, download=True, retain=False, approval_delay=0):
    if download:
        ensure_download(page, port, fixture)
        wait_for_download(device, fixture)
        print(f"PASS Chromium downloaded the {fixture.suffix} fixture into Android Downloads",
              flush=True)
    require(find_extension(page, name) is None, "Test extension is already registered")
    open_picker(page, "importPackage")
    wait_for(device.picker_active, f"Chromium did not open the picker for {fixture.suffix}")
    device.choose_fixture(fixture.name)
    wait_for(lambda: not device.picker_active(), "The Android picker did not return the selected file")
    print(f"PASS Android document picker selected the generated {fixture.suffix} fixture", flush=True)
    device.decide_permission(name, accept, approval_delay=approval_delay)
    result = wait_for(lambda: page.read("globalThis.vantaImportResult"),
                      "The native package installer did not finish", timeout=30)
    if not accept:
        require(result["ok"] is False, "The rejected package received a success response")
        require(find_extension(page, name) is None, "Rejected extension was registered")
        print("PASS native ZIP permission cancellation leaves the Profile registry unchanged")
        return None
    require(result["ok"] is True, "The native package installer rejected the approved fixture: "
            + result.get("message", "unknown reason"))

    item = wait_for(lambda: find_extension(page, name),
                    "Approved package did not join the current Profile registry", timeout=30)
    extension_id = item["id"]
    require(re.fullmatch(r"[a-p]{32}", extension_id), "Invalid Chromium extension ID")
    if not retain:
        stack.callback(release_extension, device, page, extension_id, name)
    if expected_id:
        require(extension_id == expected_id, "CRX registry ID differs from its signing key")
    return extension_id


def install_unpacked(device, browser, page, stack, workspace):
    token = f"{secrets.randbelow(10**12):012d}"
    name = f"Vanta MV3 {token} unpacked"
    folder = workspace / f"{FIXTURE_PREFIX}-{token}-unpacked"
    folder.mkdir()
    with zipfile.ZipFile(io.BytesIO(extension_zip(name))) as archive:
        archive.extractall(folder)
    remote = f"/sdcard/Documents/{folder.name}"
    device.adb("shell", "mkdir", "-p", remote)
    stack.callback(device.adb, "shell", "rm", "-rf", remote)
    for path in folder.iterdir():
        device.adb("push", str(path), f"{remote}/{path.name}")
    require(find_extension(page, name) is None, "Unpacked fixture is already registered")
    open_picker(page, "loadUnpacked")
    device.choose_fixture(folder.name, directory=True)
    item = wait_for(lambda: find_extension(page, name),
                    "The selected directory did not join the current Profile registry", timeout=30)
    extension_id = item["id"]
    stack.callback(release_extension, device, page, extension_id, name)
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
        print(f"Checking native {kind} installation", flush=True)
        if kind == "zip":
            install_fixture(device, page, stack, port, name, path, False,
                            download=not retain_crx)
        extension_id = install_fixture(
            device, page, stack, port, name, path, True, expected_id,
            download=not retain_crx and kind != "zip", retain=retain_crx and kind == "crx",
        )
        if extension_id:
            mark = secrets.token_hex(16)
            require(read_worker(browser, extension_id, mark) == "",
                    "A newly installed extension unexpectedly had stored data")
            print(f"PASS {path.suffix[1:].upper()} native approval, Profile registry and MV3 worker storage")
            if kind == "crx":
                nonce = mark
    return nonce


def protected_install_matrix(device, debug_port, proxy_port, fixtures, wait_for_zip_cleanup=False):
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
            if wait_for_zip_cleanup:
                _, zip_name, zip_path, _ = fixtures[0]
                with ExitStack() as unpacked:
                    installed = install_fixture(device, page, unpacked, proxy_port, zip_name, zip_path,
                                                True, download=False, approval_delay=35)
                    require(read_worker(browser, installed) == "", "Delayed ZIP consent lost its MV3 worker")
                print("PASS ZIP consent and Worker survived a 35-second startup cleanup window", flush=True)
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
            browser, page, stack = session
            item = wait_for(lambda: find_extension(page, name),
                            "Profile A lost its original extension registry entry", timeout=30)
            require(item["id"] == extension_id,
                    "Profile A lost its original extension registry entry")
            require(extension_enabled(page, extension_id) is False,
                    "Profile A lost its own disabled preference")
            set_extension_enabled(page, extension_id, True)
            require(read_worker(browser, extension_id) == marker_a,
                    "Profile A did not retain its original storage.local value")
            release_extension(device, page, extension_id, name)
            cleanup_a = False
            print("PASS protected A→B→A: same signed extension, separate Registry, Prefs and worker storage",
                  flush=True)
    finally:
        original_error = sys.exc_info()[0]
        try:
            if cleanup_a:
                require(activate("a") == scope_a, "Cannot recover test Profile A for cleanup")
                with management_page(debug_port, device.package, profile_suffix(scope_a)) as session:
                    release_extension(device, session[1], extension_id, name)
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            if original_error is None:
                raise
            print(f"Profile A extension cleanup failed: {error}", file=sys.stderr)
        finally:
            if lease_active:
                try:
                    device.stop_test_profile(proxy_port)
                except (OSError, RuntimeError, subprocess.SubprocessError) as error:
                    if original_error is None:
                        raise
                    print(f"Protected Profile deactivation failed: {error}", file=sys.stderr)


@contextmanager
def device_session(device, apk, devtools_socket, relay_store=False):
    require(re.fullmatch(r"[a-zA-Z0-9_.-]+", devtools_socket),
            "Invalid Android DevTools socket name")
    device.check(apk)
    device.start()
    with ExitStack() as stack:
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vanta-mv3-")))
        port = download_server(directory, stack, relay_store)
        device.adb("reverse", "--no-rebind", f"tcp:{port}", f"tcp:{port}")
        stack.callback(device.adb, "reverse", "--remove", f"tcp:{port}")
        stack.callback(device.adb, "shell", "rm", "-f", device.xml_path)
        debug_peer = device.adb("forward", "tcp:0", f"localabstract:{devtools_socket}")
        require(debug_peer.isdecimal(), "ADB did not assign a local DevTools port")
        stack.callback(device.adb, "forward", "--remove", f"tcp:{debug_peer}")
        yield directory, port, int(debug_peer), stack


def check_protected_args(package, profile_suffix, protected):
    if protected:
        require(package == ACCEPTANCE_PACKAGE, "Protected checks require the side-by-side package")
        require(profile_suffix is None, "Protected tests use instrumentation scope receipts")


def check_store_entry(device, debug, store_item=None):
    def wait_for_store(page, check, message):
        for attempt in range(3):
            try:
                return wait_for(lambda: page.read(check), message, timeout=20)
            except RuntimeError:
                if attempt == 2:
                    raise
                page.call("Page.reload", ignoreCache=True)

    device.start()
    with ExitStack() as stack:
        browser = Inspector(debug, device.package, stack)
        manager = browser.open(stack, EXTENSIONS)
        link = ("document.querySelector('extensions-manager')?.shadowRoot"
                "?.querySelector('extensions-sidebar')?.shadowRoot"
                f"?.querySelector('a[href^=\"https://{STORE_HOST}/\"]')")
        target = wait_for(lambda: manager.read(f"{link}?.href"),
                          "The Chromium extension manager has no official store entry")
        require(urlsplit(target).hostname == STORE_HOST, "Unexpected Chromium store origin")
        initial = {entry["id"] for entry in browser.request("/json/list")}
        manager_id = manager.call("Target.getTargetInfo")["targetInfo"]["targetId"]
        manager.read(f"(() => {{ ({link}).click(); }})()", gesture=True)
        entry = wait_for(lambda: next((item for item in browser.request("/json/list")
                         if urlsplit(item["url"]).hostname == STORE_HOST and
                         (item["id"] not in initial or item["id"] == manager_id)), None),
                         "The Chromium store link did not navigate to the official origin")
        if entry["id"] != manager_id:
            stack.callback(browser.close_target, entry["id"], None)
            store = stack.enter_context(Cdp(browser.socket_url(entry["webSocketDebuggerUrl"])))
        else:
            store = manager
            manager = browser.open(stack, EXTENSIONS)
        wait_for_store(store, f"location.hostname === '{STORE_HOST}' && !!document.title && "
                       "!document.querySelector('#main-frame-error') && "
                       "(document.readyState === 'complete' || "
                       "!!document.querySelector('a[href*=\"/detail/\"]'))",
                       "The Android browser could not load the official Chrome Web Store")
        print("PASS Chromium's native store entry loaded the official Chrome Web Store", flush=True)
        if store_item is None:
            return
        require(re.fullmatch(r"[a-p]{32}", store_item), "Invalid Chrome Web Store item ID")
        require(find_extension(manager, extension_id=store_item) is None,
                "The selected store fixture is already present in the test Profile")
        item = browser.open(stack, f"https://{STORE_HOST}/detail/_/{store_item}?hl=en-US")
        item.call("Page.bringToFront")
        buttons = ("Array.from(document.querySelectorAll('button,[role=button]'))"
                   ".map(b => [b.textContent.trim() || b.getAttribute('aria-label'), b])")
        button = f"({buttons}).find(([name]) => name === 'Add to Chrome')?.[1]"
        install_action = wait_for_store(
            item, f"({buttons}).find(([name]) => ['Add to Chrome', 'Add to Desktop'].includes(name))?.[0]",
            "The Chrome Web Store detail page did not expose an install action")
        if install_action == "Add to Desktop":
            # The storefront gates its Android UA to a remote desktop action.
            # Request a desktop site for this test tab and exercise the actual
            # local Chromium Web Store installer from the official listing.
            version = item.read("navigator.userAgent.match(/Chrome\\/([0-9.]+)/)?.[1]")
            require(version, "Could not read the Chromium version for the desktop site")
            desktop_ua = ("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 "
                          f"(KHTML, like Gecko) Chrome/{version} Safari/537.36")
            item.call("Emulation.setUserAgentOverride", userAgent=desktop_ua, platform="Linux x86_64")
            item.call("Page.reload")
        wait_for_store(item, f"!!({button}) && !({button}).disabled",
                       "Chrome Web Store does not expose the requested item's Add to Chrome entry")
        name = item.read("document.querySelector('h1').textContent.trim()")
        require(name, "Chrome Web Store did not provide the selected extension's name")
        try:
            item.click(button)
            device.decide_permission(name, accept=True)
            wait_for(lambda: find_extension(manager, extension_id=store_item),
                     "The store fixture was not installed", timeout=30)
            require(extension_enabled(manager, store_item), "Chromium did not enable the store extension")
        finally:
            installed = find_extension(manager, extension_id=store_item)
            if installed is not None:
                release_extension(device, manager, store_item, installed["name"])
        print("PASS official Web Store download and native installation approval", flush=True)


def check_private_library(device, debug_peer, port, directory):
    code = f"{secrets.randbelow(10**12):012d}"
    name = f"Vanta Private {code}"
    path = directory / f"{FIXTURE_PREFIX}-{code}-private.crx"
    contents, signer = signed_crx(extension_zip(name), directory)
    path.write_bytes(contents)
    device.start()
    with management_page(debug_peer, device.package) as (browser, page, cleanup):
        with ExitStack() as tabs:
            library = browser.open(tabs, f"http://127.0.0.1:{port}/library/{path.name}")
            package_url = wait_for(lambda: library.read("document.querySelector('#package')?.href"),
                                   "The private package listing did not load")
            digest = library.read("document.querySelector('#digest').textContent")
        require(package_url == f"http://127.0.0.1:{port}/{path.name}"
                and digest == hashlib.sha256(contents).hexdigest(),
                "The private listing did not advertise the expected URL and SHA-256")

        def submit(expected_digest):
            page.call("Page.bringToFront")
            page.click(f"{TOOLBAR}.querySelector('#importPrivateCrx')")
            page.read(f"""(() => {{
              const api = chrome.developerPrivate;
              const original = api.installDroppedFile;
              globalThis.vantaPrivateResult = null;
              api.installDroppedFile = function(...args) {{
                api.installDroppedFile = original;
                const receipt = original.apply(this, args);
                receipt.then(() => {{ globalThis.vantaPrivateResult = {{ok:true}}; }},
                  error => {{ globalThis.vantaPrivateResult = {{ok:false, message:error.message}}; }});
                return receipt;
              }};
              const toolbar = {TOOLBAR};
              toolbar.querySelector('#privateDownloadUrl').value = {json.dumps(package_url)};
              toolbar.querySelector('#privatePackageDigest').value = {json.dumps(expected_digest)};
              setTimeout(() => toolbar.querySelector('#privateImportSubmit').click(), 150);
            }})()""", gesture=True)

        wrong_digest = ('1' if digest[0] == '0' else '0') + digest[1:]
        submit(wrong_digest)
        rejected = wait_for(lambda: page.read("globalThis.vantaPrivateResult"),
                            "The private digest mismatch did not finish", timeout=40)
        require(not rejected["ok"] and "Could not stage" in rejected.get("message", "")
                and find_extension(page, extension_id=signer) is None,
                "The private SHA-256 mismatch did not reach the staging rejection")
        print("PASS private CRX with an incorrect digest was rejected", flush=True)

        submit(digest)
        device.decide_permission(name, accept=True)
        result = wait_for(lambda: page.read("globalThis.vantaPrivateResult"),
                          "The private CRX installer did not finish", timeout=40)
        require(result["ok"], "Chromium did not import the verified private CRX")
        item = wait_for(lambda: find_extension(page, extension_id=signer),
                        "The downloaded CRX was not registered under its signing ID")
        cleanup.callback(release_extension, device, page, signer, item["name"])
        require(read_worker(browser, signer, code) == "", "The private extension failed to initialize")
        print("PASS private listing download, Profile staging, CRX verification and native permissions", flush=True)


def install(apk, package, devtools_socket, expected_profile_suffix, verify_profile_isolation,
            store_item=None, wait_for_zip_cleanup=False):
    check_protected_args(package, expected_profile_suffix, verify_profile_isolation)
    require(not wait_for_zip_cleanup or verify_profile_isolation,
            "The startup cleanup regression requires the protected Profile handoff")
    device = Device(package)
    with device_session(device, apk, devtools_socket, verify_profile_isolation) as session:
        directory, port, debug_peer, stack = session

        fixtures = []
        for kind in ("zip", "crx"):
            code = f"{secrets.randbelow(10**12):012d}"
            name = f"Vanta MV3 {code} {kind}"
            contents = extension_zip(name)
            expected_id = None
            suffix = "zip"
            if kind == "crx":
                contents, expected_id = signed_crx(contents, directory)
                suffix = "crx"
            path = directory / f"{FIXTURE_PREFIX}-{code}-{kind}.{suffix}"
            path.write_bytes(contents)
            if verify_profile_isolation:
                device.stage_fixture(path, stack)
            else:
                stack.callback(device.adb, "shell", "rm", "-f", f"/sdcard/Download/{path.name}")
            fixtures.append((kind, name, path, expected_id))

        if verify_profile_isolation:
            protected_install_matrix(device, debug_peer, port, fixtures, wait_for_zip_cleanup)
            device.select_profile("a", port)
        else:
            with management_page(debug_peer, package, expected_profile_suffix) as profile:
                browser, page, cleanup = profile
                install_matrix(device, browser, page, cleanup, port, fixtures, retain_crx=False)

        def check_unpacked():
            with management_page(debug_peer, package, expected_profile_suffix) as profile:
                browser, page, cleanup = profile
                install_unpacked(device, browser, page, cleanup, directory)

        checks = (
            ("Private library", lambda: check_private_library(device, debug_peer, port, directory)),
            ("Chrome Web Store", lambda: check_store_entry(device, debug_peer, store_item)),
            ("Unpacked directory", check_unpacked),
        )
        failures = []
        try:
            for label, check in checks:
                try:
                    check()
                except (OSError, RuntimeError, subprocess.SubprocessError) as error:
                    failures.append(f"{label}: {error}")
        finally:
            if verify_profile_isolation:
                device.stop_test_profile(port)
        require(not failures, "\n".join(failures))


def check_tab_events(browser, stack, extension_id, origin, foreign_url):
    page = browser.open(stack, f"chrome-extension://{extension_id}/probe.html")
    wait_for(lambda: page.read("document.body?.dataset.result === 'pass'"),
             "The fixture worker was unavailable for the tabs test")
    args = json.dumps({"origin": origin, "foreignUrl": foreign_url})
    window = page.read(f"({TAB_CHECK_JS})({args})")
    require(isinstance(window, int) and window > 0, "Missing stable extension window ID")
    return page, window


def check_focus_event(device, page, window_id):
    device.ensure_foreground()
    page.read("""(() => {
        globalThis.testFocus = [];
        chrome.windows.onFocusChanged.addListener(id => testFocus.push(id));
    })()""")
    page.call("Page.bringToFront")
    device.adb("shell", "input", "keyevent", "KEYCODE_HOME")
    try:
        wait_for(lambda: not device.in_foreground(), "Chromium did not leave the foreground")
        wait_for(lambda: page.read("document.visibilityState === 'hidden'"),
                 "Android did not hide the extension tab when Chromium moved to the background")
    finally:
        device.start()
    try:
        wait_for(lambda: page.read(f"testFocus.includes(chrome.windows.WINDOW_ID_NONE) && "
                                   f"testFocus.at(-1) === {window_id}"),
                 "Android did not report focus loss and restoration for the same Profile window")
    except RuntimeError as error:
        observed = page.read("testFocus")
        raise RuntimeError(f"{error}. Received focus events: {observed}") from error
    print("PASS Android windows.onFocusChanged uses the active Profile window ID", flush=True)


def check_popup(device, browser, stack, extension_id, name, origin):
    device.ensure_foreground()
    content = browser.open(stack, f"{origin}/tab-content")
    wait_for(lambda: content.read("document.querySelector('#fixture')?.value === 'filled'"),
             "The MV3 content script did not fill the loopback fixture")
    content.call("Page.bringToFront")
    button_label = ("Save Vanta popup value",)

    def open_popup():
        device.ensure_foreground()
        content.call("Page.bringToFront")
        device.open_extensions_menu()
        scrolls = 0

        def find_action():
            nonlocal scrolls
            nodes = [node for node in device.snapshot() if node.get("package") == device.package]
            for node in nodes:
                field = node.get("resource-id", "").rsplit("/", 1)[-1]
                if field == "extensions_menu_item_title" and name in node.get("text", ""):
                    return node
            menu = next((node for node in nodes if node.get("resource-id", "").endswith(
                "/extensions_menu_items") and node.get("scrollable") == "true"), None)
            if menu is not None and scrolls < 8:
                device.scroll(menu)
                scrolls += 1
            return None

        try:
            action = wait_for_node(find_action, "The installed extension is missing from the toolbar menu",
                                   timeout=25)
            device.tap(action)
        except RuntimeError:
            menu_close = device.control("extensions_menu_close_button")
            if menu_close is not None:
                device.tap(menu_close)
            raise
        return wait_for_node(lambda: device.control(text=button_label),
                             "The action popup could not reach its active Profile tab")

    try:
        device.tap(open_popup())
        wait_for(lambda: device.control("design_bottom_sheet") is None,
                 "window.close() did not release the action popup")
        open_popup()
        device.adb("shell", "input", "keyevent", "KEYCODE_BACK")
        wait_for(lambda: device.control("design_bottom_sheet") is None,
                 "The back action did not release the action popup")
    finally:
        if device.control("design_bottom_sheet") is not None:
            device.adb("shell", "input", "keyevent", "KEYCODE_BACK")
    with ExitStack() as probe:
        page = browser.open(probe, f"chrome-extension://{extension_id}/probe.html")
        require(page.read("chrome.storage.local.get('popup').then(data => data.popup === true)"),
                "The real action popup click did not persist its value")
    print("PASS toolbar popup reached the active tab, saved state, closed and reopened", flush=True)


def check_worker_reclaim(device, browser, extension_id):
    device.ensure_foreground()
    marker = secrets.token_hex(16)
    receipt = worker_receipt(browser, extension_id, marker)
    worker_url = f"chrome-extension://{extension_id}/worker.js"

    def running_worker():
        targets = browser.browser.call("Target.getTargets")["targetInfos"]
        return next((target["targetId"] for target in targets
                     if target["type"] == "service_worker" and target["url"] == worker_url), None)

    old_target = wait_for(running_worker, "No live extension Worker before memory reclaim")
    device.adb("shell", "input", "keyevent", "KEYCODE_HOME")
    try:
        wait_for(lambda: not device.in_foreground(), "Chromium did not leave the foreground")
        command = ["adb", *device.target(), "shell", "am", "send-trim-memory", device.package, "HIDDEN"]
        signal = subprocess.run(command, capture_output=True, text=True, timeout=10)
        try:
            # Android can deliver UI_HIDDEN as part of Home and reject a second
            # request at that level. The fresh Worker's target must retire early
            # either way, well before Chromium's normal idle timeout.
            wait_for(lambda: running_worker() != old_target,
                     "onTrimMemory did not reclaim the idle extension Worker", timeout=8)
        except RuntimeError as error:
            detail = signal.stderr.strip() or signal.stdout.strip()
            if signal.returncode and detail:
                raise RuntimeError(f"{error}. Android replied: {detail}") from error
            raise
    finally:
        device.start()
    revived = worker_receipt(browser, extension_id)
    require(revived["instance"] and revived["instance"] != receipt["instance"]
            and revived["previous"] == marker, "Worker restart lost its persistent state")
    print("PASS Android onTrimMemory retired the idle Worker and storage survived restart", flush=True)


def remove_profile_tab(device, port, debug, scope, url):
    require(device.select_profile("a", port) == scope, "Cannot recover Profile A for tab cleanup")
    with ExitStack() as stack:
        browser = Inspector(debug, device.package, stack)
        targets = browser.browser.call("Target.getTargets")["targetInfos"]
        for target in targets:
            if target["type"] == "page" and target["url"] == url:
                browser.close_target(target["targetId"], None)


def tabs_popup(apk, package, devtools_socket, profile_suffix, protected):
    check_protected_args(package, profile_suffix, protected)
    device = Device(package)
    with device_session(device, apk, devtools_socket) as (directory, port, debug, stack):
        code = f"{secrets.randbelow(10**12):012d}"
        name = f"Vanta Tabs {code}"
        path = directory / f"{FIXTURE_PREFIX}-{code}-tabs.crx"
        package_bytes, extension_id = signed_crx(extension_zip(name, tabs_popup=True), directory)
        path.write_bytes(package_bytes)
        device.stage_fixture(path, stack)
        origin = f"http://127.0.0.1:{port}"
        label_url = f"{origin}/tab-start?profile=a"

        if protected:
            scope = device.select_profile("a", port)
            stack.callback(device.stop_test_profile, port)
            profile_suffix = f"/app_vanta_{scope}/Default"
        with management_page(debug, package, profile_suffix) as (browser, page, cleanup):
            require(install_fixture(device, page, cleanup, port, name, path, True,
                                    extension_id, download=False) == extension_id,
                    "Could not install the signed MV3 tabs fixture")
            with ExitStack() as scenes:
                _, win = check_tab_events(browser, scenes, extension_id, origin, None)
                print("PASS tabs.create/update/query/remove and four stable-ID events", flush=True)
                print("Checking the Android action popup", flush=True)
                check_popup(device, browser, scenes, extension_id, name, origin)
                denied = browser.open(scenes, "about:blank")
                blocked = denied.call("Page.navigate", url=f"{origin}/vanta-test-denied")
                require(blocked.get("errorText") == "net::ERR_BLOCKED_BY_CLIENT",
                        "The MV3 DNR rule did not block the loopback negative control")
                print("PASS MV3 declarative rule blocked the loopback navigation", flush=True)
            print("Checking the Android memory callback", flush=True)
            check_worker_reclaim(device, browser, extension_id)
            print("Checking the Android window focus events", flush=True)
            with ExitStack() as tabs:
                focus_probe = browser.open(tabs, f"chrome-extension://{extension_id}/probe.html")
                check_focus_event(device, focus_probe, win)
        if protected:
            # Keep the synthetic tab open across the cold handoff after the
            # management page and extension fixture have been cleaned up.
            with ExitStack() as tabs:
                browser = Inspector(debug, package, tabs)
                browser.browser.call("Target.createTarget", url=label_url, background=True)
            stack.callback(remove_profile_tab, device, port, debug, scope, label_url)
            scope_b = device.select_profile("b", port)
            require(scope_b != scope, "Protected handoffs did not change Profile")
            with management_page(debug, package, f"/app_vanta_{scope_b}/Default") as session:
                browser, page, cleanup = session
                require(find_extension(page, name) is None, "Profile B inherited the action")
                install_fixture(device, page, cleanup, port, name, path, True,
                                extension_id, download=False)
                check_tab_events(browser, cleanup, extension_id, origin, label_url)
                print("PASS Profile B saw its own tabs, windows and independently installed action", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", choices=("preflight", "install", "tabs-popup"), required=True)
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--generated-flags", type=Path)
    parser.add_argument("--package", default=DEFAULT_PACKAGE)
    parser.add_argument("--devtools-socket", default="chrome_devtools_remote")
    parser.add_argument("--expected-profile-suffix")
    parser.add_argument("--verify-profile-isolation", action="store_true")
    parser.add_argument("--wait-for-zip-cleanup", action="store_true",
                        help="Keep the ZIP permission prompt open across the startup cleanup interval")
    parser.add_argument("--store-item", help="Also exercise native installation of the official store item ID")
    args = parser.parse_args()
    try:
        if args.suite == "preflight":
            preflight(args.apk, args.generated_flags)
        elif args.suite == "install":
            install(args.apk, args.package, args.devtools_socket, args.expected_profile_suffix,
                    args.verify_profile_isolation, args.store_item, args.wait_for_zip_cleanup)
        else:
            tabs_popup(args.apk, args.package, args.devtools_socket, args.expected_profile_suffix,
                       args.verify_profile_isolation)
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired, zipfile.BadZipFile) as error:
        parser.exit(1, f"Android extension verification failed: {error}\n")


if __name__ == "__main__":
    main()
