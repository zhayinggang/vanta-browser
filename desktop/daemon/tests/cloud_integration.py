#!/usr/bin/env python3
"""macOS T-301 acceptance against a real Go API, PostgreSQL, Redis and Keychain."""
import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from uuid import uuid4

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(REPO / "chromium-patches/tests"))
from bookmark_bridge import Backend, HTTPS_REQUEST, SHARED, SYNC, checked, require, stop_process, wait_for
from extensions_desktop import stop_daemon
from profile_matrix import daemon_rpc, wait_daemon
from server_mcp import Mcp, admin

CRX = REPO / "core-sdk/crates/core-sync/tests/support/rsa-v1.crx"
FINGERPRINT = {"schema_version": 1, "platform": "macos", "languages": ["fr-CA"]}
MERGED_URL = "https://bookmark-fixture.example.invalid/import"


def go_test_ca(directory):
    # Darwin Go builds normally use the system trust store. Give just the
    # test API outbound client the ephemeral provider root without installing it.
    source = REPO / "server/cmd/api/main.go"
    replacement = directory / "api_fixture.go"
    main = source.read_text().replace("import (", 'import (\n"crypto/x509"', 1)
    replacement.write_text(main + """
func init() {
    pem, err := os.ReadFile(os.Getenv("VANTA_TEST_PROVIDER_CA"))
    if err != nil { panic("cannot read provider fixture CA") }
    roots := x509.NewCertPool()
    if !roots.AppendCertsFromPEM(pem) { panic("invalid provider fixture CA") }
    transport := http.DefaultTransport.(*http.Transport).Clone()
    transport.TLSClientConfig = &tls.Config{RootCAs: roots, MinVersion: tls.VersionTLS13}
    http.DefaultTransport = transport
}
""")
    overlay = directory / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {str(source): str(replacement)}}))
    return overlay


class CloudBackend(Backend):
    def __init__(self, directory, stack):
        self.stack = stack
        previous = os.environ.get("GOFLAGS")
        flags = (previous + " " if previous else "") + f"-overlay={go_test_ca(directory)}"
        try:
            os.environ["GOFLAGS"] = flags
            super().__init__(directory, stack)
        finally:
            if previous is None:
                os.environ.pop("GOFLAGS", None)
            else:
                os.environ["GOFLAGS"] = previous

    def start(self):
        api_file = self.directory / "upstream"
        self.otp_file = self.directory / "otp"
        fixture = subprocess.Popen(
            ["node", HERE / "fixture/cloud.cjs", self.ca,
             self.environment["VANTA_TLS_CERT"], self.environment["VANTA_TLS_KEY"],
             CRX, api_file, self.otp_file], stdout=subprocess.PIPE, text=True,
        )
        self.stack.callback(stop_process, fixture)
        port = int(fixture.stdout.readline())
        self.gateway = f"https://127.0.0.1:{port}"
        self.environment.update({
            "VANTA_TEST_PROVIDER_CA": str(self.ca),
            "VANTA_OTP_GATEWAY_URL": self.gateway + "/otp",
            "VANTA_OTP_GATEWAY_TOKEN": "fixture-gateway",
            "VANTA_PROXY_VAULT_ADDR": self.gateway,
            "VANTA_PROXY_VAULT_TOKEN": "fixture-vault",
            "VANTA_PROXY_VAULT_KEY": "fixture-key",
            "VANTA_OBJECT_BUCKET": "vanta-test",
            "VANTA_OBJECT_PROVIDER": "s3",
            "VANTA_OBJECT_REGION": "us-east-1",
            "VANTA_OBJECT_ENDPOINT": self.gateway,
            "VANTA_OBJECT_ACCESS_KEY_ID": "fixture-key",
            "VANTA_OBJECT_SECRET_ACCESS_KEY": secrets.token_hex(24),
            "VANTA_EXTENSION_CATALOG_URL": self.gateway + "/catalog",
        })
        super().start()
        api_file.write_text(self.origin)

    def exercise(self, resource, method="GET", payload=None):
        status, body = json.loads(checked(
            ["node", "-e", HTTPS_REQUEST], "loopback exercise request failed",
            input=json.dumps({"origin": self.gateway, "path": "/exercise/" + resource,
                              "ca": str(self.ca), "token": None,
                              "payload": ({} if payload is None else payload) if method == "POST" else None})
            .encode(), timeout=10,
        ))
        return json.loads(body) if status == 200 else status


def build_kernel_launcher(directory, script):
    # The daemon spawns the browser binary directly; Windows cannot exec an
    # extension-less Python script, so compile a tiny stdio-forwarding launcher.
    source = directory / "kernel_launcher.rs"
    source.write_text(
        "fn main() {\n"
        "    let args: Vec<String> = std::env::args().skip(1).collect();\n"
        "    let own = std::process::id().to_string();\n"
        "    let status = std::process::Command::new(" + json.dumps(sys.executable) + ")\n"
        '        .arg("' + str(script).replace("\\", "\\\\") + '")\n'
        "        .env(\"VANTA_KERNEL_PID\", &own)\n"
        "        .args(&args).status().unwrap();\n"
        "    std::process::exit(status.code().unwrap_or(1));\n"
        "}\n")
    exe = directory / "kernel-launcher.exe"
    checked(["rustc", str(source), "-o", str(exe)], "could not build the kernel launcher", timeout=120)
    return exe


def nt_canonical(path):
    import ctypes
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateFileW.restype = ctypes.c_void_p
    handle = kernel32.CreateFileW(str(path), 0, 7, None, 3, 0x02000000, None)
    if handle in (None, ctypes.c_void_p(-1).value):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        buffer = ctypes.create_unicode_buffer(4096)
        length = kernel32.GetFinalPathNameByHandleW(handle, buffer, 4096, 0)
        if not length or length >= 4096:
            raise RuntimeError("could not canonicalize the daemon IPC root")
        return buffer[:length]
    finally:
        kernel32.CloseHandle(handle)


def nt_credential(root, item, operation):
    scope = hashlib.sha256(nt_canonical(root).encode()).hexdigest()
    name = hashlib.sha256(f"io.vanta.daemon.{scope}:{item}".encode()).hexdigest()
    path = Path(root) / "credentials" / name
    if operation == "find-generic-password":
        return 0 if path.exists() else 1
    if operation == "delete-generic-password":
        try:
            path.unlink()
            return 0
        except FileNotFoundError:
            return 1
    raise RuntimeError("unsupported credential operation")


def keychain(root, origin, operation, account, session, device):
    item = f"vanta.auth.v1/{origin}/{device}/{account}/{session}"
    if os.name == "nt":
        return nt_credential(root, item, operation)
    service = "io.vanta.daemon." + hashlib.sha256(os.fsencode(root.resolve())).hexdigest()
    return subprocess.run(["security", operation, "-s", service, "-a", item],
                          capture_output=True, timeout=10).returncode


def registered_session(backend, device, latest=True):
    order = " ORDER BY created_at DESC LIMIT 1" if latest else ""
    rows = backend.sql(
        f"SELECT user_id::text || ' ' || id::text FROM user_sessions WHERE device_id='{device}'{order};"
        .encode()).decode().splitlines()
    return [row.split() for row in rows]


def start_device(stack, daemon, backend, root, kernel, log):
    environment = dict(os.environ, VANTA_IPC_DIR=str(root), VANTA_BROWSER_MODE="custom",
                       VANTA_BROWSER_BIN=str(kernel), VANTA_API_BASE_URL=backend.gateway + "/api/v1",
                       VANTA_API_CA_CERT=str(backend.ca))
    with log.open("ab") as output:
        process = subprocess.Popen([daemon, "--parent-stdio"], env=environment, stdin=subprocess.PIPE,
                                   stdout=output, stderr=subprocess.STDOUT)
    stack.callback(stop_daemon, process)
    wait_daemon(root, process)
    return process


def run(daemon, electron_client):
    with ExitStack() as stack:
        # Exited Windows processes release file handles shortly after wait()
        # returns, so a lingering daemon lock must not fail an otherwise green run.
        temp_options = {"ignore_cleanup_errors": True} if os.name == "nt" else {"dir": "/tmp"}
        directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vanta-t301-", **temp_options)))
        backend = CloudBackend(directory, stack)
        backend.seed(8)
        root = directory / "device"
        log = directory / "daemon.log"
        kernel = directory / "browser"
        shutil.copyfile(HERE / "fixture/bookmark_kernel.py", kernel)
        kernel.chmod(0o700)
        if os.name == "nt":
            kernel = build_kernel_launcher(directory, kernel)
        start_device(stack, daemon, backend, root, kernel, log)
        device = (root / "device.id").read_text()
        private_proxy = secrets.token_hex(20)

        def scrub(reply):
            signed = json.dumps(reply)
            require(not any(value in signed for value in (
                backend.password, private_proxy, "access_token", "refresh_token",
                "X-Amz-Signature", str(directory), "private-proxy-user",
            )), "credential, signature, or local path crossed the IPC boundary")
            return reply

        def ipc(method, error=None, **fields):
            reply = scrub(daemon_rpc(root, method, **fields))
            if error is None:
                require(reply["ok"], f"{method} unexpectedly failed: {reply.get('error')}")
            else:
                require(reply == {"ok": False, "error": error},
                        f"{method} failed to enforce its boundary: {reply.get('error')}")
            return reply

        def electron(method, **fields):
            reply = json.loads(checked(
                ["node", "-e", """
const input = JSON.parse(require('node:fs').readFileSync(0));
require(process.argv[1]).callDaemon(input.root, input.request).then(reply => {
  process.stdout.write(JSON.stringify(reply));
}).catch(() => process.exitCode = 1);
""", electron_client], "Electron transport could not invoke the daemon",
                input=json.dumps({"root": str(root), "request": {"method": method, **fields}}).encode(),
                timeout=15,
            ))
            return scrub(reply)

        def erase_keychain():
            for account, session in registered_session(backend, device, latest=False):
                keychain(root, backend.gateway, "delete-generic-password", account, session, device)
            index = f"vanta.auth.v1/{backend.gateway}/{device}/index"
            if os.name == "nt":
                nt_credential(root, index, "delete-generic-password")
            else:
                service = "io.vanta.daemon." + hashlib.sha256(os.fsencode(root.resolve())).hexdigest()
                subprocess.run(["security", "delete-generic-password", "-s", service, "-a", index],
                               capture_output=True, timeout=10)

        stack.callback(erase_keychain)
        ipc("listProfiles", error="unauthorized")
        lower_cred = {"method": "password", "account": backend.account, "password": backend.password}
        login = ipc("login", input=lower_cred)
        owner = login["state"]["account"]
        require(login["state"]["authStatus"] == "active", "password login did not activate SDK")
        [(account, session)] = registered_session(backend, device)
        require(account == owner and keychain(root, backend.gateway, "find-generic-password",
                                              account, session, device) == 0,
                "real session credentials did not enter the scoped Keychain")
        ipc("listProfiles")
        require(backend.exercise("status")["refreshes"] >= 1, "SDK did not renew silently")
        print("PASS password login, Keychain, and real refresh", flush=True)

        ipc("syncNow")
        shared = ipc("getBookmarkTree")["data"]
        require(len(shared) == 10 and {n["rootKind"] for n in shared if n["rootKind"]} ==
                {"bookmark_bar", "other"}, "shared cloud bookmark projection is incomplete")
        open_count = wait_for(lambda: backend.exercise("status")["upgrades"],
                              "SDK did not open its bookmark WSS connection")
        require(backend.exercise("toggle-realtime", "POST")["realtimePaused"],
                "fixture did not drop the WebSocket")
        snapshot = backend.snapshot()
        bar = next(node["node_uuid"] for node in snapshot["nodes"] if node["root_kind"] == "bookmark_bar")
        missed = str(uuid4())
        backend.request(SYNC, {"scope_id": SHARED, "batch_id": str(uuid4()),
                               "base_version": snapshot["sync_version"], "ops": [{
            "op": "create", "node": {"node_uuid": missed, "parent_uuid": bar, "title": "While WSS was down",
                                    "url": "https://bookmark-fixture.example.invalid/missed", "node_type": "url",
                                    "rank_key": "zyyyyyyyyyyyyyyy"},
        }]})
        require(not backend.exercise("toggle-realtime", "POST")["realtimePaused"],
                "fixture did not restore WebSocket access")
        wait_for(lambda: backend.exercise("status")["upgrades"] > open_count,
                 "SDK did not reconnect its bookmark WSS connection")
        wait_for(lambda: any(row["id"] == missed for row in ipc("getBookmarkTree")["data"]),
                 "SDK did not compensate for a missed bookmark notification")
        template = ipc("saveProfileTemplate", input={"name": "Desktop fixture", "fingerprint": FINGERPRINT})["data"]
        require(template["id"] in [t["id"] for t in ipc("listProfileTemplates")["data"]],
                "saved template is not returned")
        require(ipc("generateProfile", platform="macos", templateId=template["id"])["data"]["schema_version"] == 1,
                "Go template generation was not wired")
        profile_input = {"name": "Desktop cloud", "bookmarkMode": "profile_isolated", "fingerprint": FINGERPRINT,
                         "proxy": {"scheme": "http", "host": "127.0.0.1", "port": 7777,
                                   "username": "private-proxy-user", "password": private_proxy}}
        profile = ipc("saveProfile", input=profile_input)["data"]["id"]
        ipc("saveProfile", input=dict(profile_input, id=profile, name="Updated cloud"))
        detail = ipc("getProfile", profileId=profile)["data"]
        require(detail["hasProxy"] and detail["name"] == "Updated cloud" and detail["fingerprint"] == FINGERPRINT,
                "cloud profile details or credential projection is incorrect")
        require(electron("getProfile", profileId=profile).get("data") == detail,
                "Electron transport did not decode the real cloud profile")
        require(len(electron("getBookmarkTree").get("data", [])) == 11,
                "Electron transport did not decode the real bookmark projection")
        require(profile in [row["id"] for row in ipc("listProfiles")["data"]], "saved profile not listed")

        def initial_choice(scope, choice):
            ipc("startProfile", profileId=scope)
            try:
                def awaiting():
                    return any(event["scopeId"] == scope and event.get("awaitingInitialChoice")
                               for event in ipc("pollAccount")["syncEvents"])

                wait_for(awaiting, "native bookmark import was not published")
                ipc("resolveInitialBookmarks", profileId=scope, choice=choice)
                result = ipc("getBookmarkTree", profileId=scope)["data"]
                require(sum(bool(row["rootKind"]) for row in result) == 2, "initial import lost permanent roots")
                require(any(node["url"] == MERGED_URL for node in result) == (choice == "merge"),
                        "initial choice did not preserve the expected local changes")
            finally:
                ipc("stopProfile", profileId=scope)

        initial_choice(profile, "merge")
        alternate = ipc("saveProfile", input=dict(profile_input, name="Overwrite cloud", proxy=None))["data"]["id"]
        initial_choice(alternate, "overwrite")
        ipc("deleteProfile", profileId=alternate)
        require(alternate not in [p["id"] for p in ipc("listProfiles")["data"]], "profile was not deleted")
        print("PASS cloud environment, templates, WSS bookmark catch-up and both import choices", flush=True)

        malformed = directory / "invalid.crx"
        malformed.write_bytes(b"not a signed CRX")
        ipc("uploadExtension", path=str(malformed), error="invalid_argument")
        ipc("uploadExtension", path=str(CRX), expectedAccount=str(uuid4()), error="unauthorized")
        package = ipc("uploadExtension", path=str(CRX), expectedAccount=owner)["data"]
        require(package["sha256"] == hashlib.sha256(CRX.read_bytes()).hexdigest(), "verified CRX digest differs")
        require(package == ipc("favoriteExtension", crxId=package["crxId"])["data"], "store favorite not available")
        require(package in ipc("listExtensionPackages")["data"], "private CRX did not persist")
        assignment_in = {key: package[key] for key in ("crxId", "version")}
        assignment_in.update(scope="global", targetProfileId=None, enabled=True, autoUpdate=False)
        assignment = ipc("saveExtensionAssignment", input=assignment_in)["data"]
        override = ipc("saveExtensionAssignment", input=dict(
            assignment_in, scope="profile", targetProfileId=profile, autoUpdate=True))["data"]
        require(ipc("listExtensions", profileId=profile)["data"][0]["id"] == override["id"],
                "profile assignment does not override account default")
        ipc("stageProfileExtension", profileId=profile, assignmentId=assignment["id"], error="invalid_argument")
        staged = ipc("stageProfileExtension", profileId=profile, assignmentId=override["id"])["data"]
        require(staged["sha256"] == package["sha256"], "downloaded stage digest does not match")
        path = root / "local-profiles" / profile / "vanta-extension-sources" / (staged["sha256"] + ".crx")
        require(path.read_bytes() == CRX.read_bytes(), "CRX has no verified per-environment physical stage")
        require(electron("listExtensions", profileId=profile).get("data") == [override],
                "Electron transport did not decode the redacted assignment")
        disabled = dict(assignment_in, id=override["id"], scope="profile", targetProfileId=profile,
                        enabled=False, autoUpdate=False)
        ipc("saveExtensionAssignment", input=disabled)
        ipc("stageProfileExtension", profileId=profile, assignmentId=override["id"], error="invalid_argument")
        ipc("deleteExtensionAssignment", assignmentId=override["id"])
        print("PASS verified CRX upload, favorite, scoped override, download and isolated staging", flush=True)

        settings = admin(root, "getDesktopSettings")["settings"]
        grant = admin(root, "setMcpAccess", settings["workspace"], access="control",
                      authGeneration=settings["authGeneration"], profiles=[{"id": profile, "name": "Cloud"}])
        mcp = Mcp(stack, grant["mcpConfig"]["mcpServers"]["vanta"])
        require(mcp.call("sync_now", profileId=profile)["structuredContent"]["synced"],
                "authorized MCP could not sync the cloud profile")
        require(mcp.call("sync_status", profileId=profile)["structuredContent"]["sync"]["pending"] == 0,
                "MCP did not return the SDK sync status")
        require(backend.exercise("status")["upgrades"] > 0, "SDK did not open WSS")
        require(backend.exercise("replay", "POST") == 401, "Go did not detect consumed refresh token replay")
        wait_for(lambda: ipc("pollAccount")["state"].get("authStatus") == "revoked",
                 "WSS revocation did not clear the daemon state")
        require(electron("pollAccount").get("state", {}).get("authStatus") == "revoked",
                "Electron transport did not decode the revocation event")
        require(keychain(root, backend.gateway, "find-generic-password", account, session, device) != 0,
                "revoked session left credentials in Keychain")
        ipc("getBookmarkTree", error="unauthorized")
        ipc("startProfile", profileId=profile, error="unauthorized")
        require(mcp.child.wait(timeout=8) == 0, "revoked account retained its MCP connection")
        revoked = admin(root, "getDesktopSettings")["settings"]
        require(revoked["access"] is None, "grant survived WSS revocation")
        rejected = admin(root, "setMcpAccess", revoked["workspace"], access="read",
                         authGeneration=revoked["authGeneration"], profiles=[{"id": profile, "name": "Cloud"}])
        require(rejected.get("error") == "unauthorized", "signed-out user could grant another account's profile")
        print("PASS real WSS revocation, including the authorized MCP sync session", flush=True)

        ipc("requestOtp", target=backend.account)
        code = backend.otp_file.read_text()
        otp = ipc("login", input={"method": "otp", "target": backend.account, "code": code})
        require(otp["state"]["account"] == owner, "OTP login restored the wrong account")
        ipc("syncNow")
        require(len(ipc("getBookmarkTree")["data"]) == 11, "OTP account cannot reach its bookmarks")
        [(otp_account, otp_session)] = registered_session(backend, device)
        require(otp_session != session, "OTP did not create a new account session")
        ipc("logout", clearLocalData=True)
        require(keychain(root, backend.gateway, "find-generic-password", otp_account, otp_session, device) != 0,
                "clear logout left credentials in Keychain")
        require(ipc("state")["state"]["account"] is None, "clear logout left an active projection")
        with sqlite3.connect(root / "sync.sqlite3") as local:
            require(local.execute("SELECT COUNT(*) FROM bookmark_nodes").fetchone()[0] == 0,
                    "clear logout left bookmark data in SDK SQLite")
        print("PASS real OTP delivery, OTP login, and logout clearing Keychain and SDK data", flush=True)

        backend.account = "other-cloud-fixture@example.invalid"
        backend.create_account()
        ipc("login", input=dict(lower_cred, account=backend.account))
        ipc("getProfile", profileId=profile, error="invalid_argument")
        ipc("getBookmarkTree", profileId=profile, error="invalid_argument")
        ipc("profileStatus", profileId=profile, error="unauthorized")
        ipc("startProfile", profileId=profile, error="unauthorized")
        ipc("stageProfileExtension", profileId=profile, assignmentId=assignment["id"], error="invalid_argument")
        require(ipc("listExtensionPackages")["data"] == [], "another account saw private packages")
        [(second_account, second_session)] = registered_session(backend, device)
        require(backend.exercise("toggle-api", "POST")["apiPaused"], "fixture API did not pause")
        wait_for(lambda: backend.exercise("status")["offlineProbes"] >= 1,
                 "desktop did not detect the API outage", timeout=18)
        ipc("logout", clearLocalData=False)
        require(ipc("state")["state"]["account"] is None, "offline logout did not detach the account")
        require(keychain(root, backend.gateway, "find-generic-password", second_account, second_session,
                         device) == 0, "offline logout lost the protected pending revocation")
        require(not backend.exercise("toggle-api", "POST")["apiPaused"], "fixture API did not return")
        wait_for(lambda: keychain(root, backend.gateway, "find-generic-password", second_account, second_session,
                                  device) != 0, "reconnecting did not complete pending logout", timeout=18)
        require(backend.sql(f"SELECT revoked_at IS NOT NULL FROM user_sessions WHERE id='{second_session}';"
                            .encode()).strip() == b"t", "pending logout did not revoke the durable Go session")
        print("PASS offline logout and durable revocation after the same daemon reconnects", flush=True)

        combined = log.read_text() + (directory / "api.log").read_text()
        require(all(marker not in combined for marker in (
            backend.password, private_proxy, code, "bookmark-fixture.example.invalid",
            "private-proxy-user", "X-Amz-Signature",
        )), "backend or daemon log includes fixture secrets")
        require(backend.exercise("audit", "POST", combined)["redacted"], "logs include issued bearer credentials")
        print("PASS cross-account IPC isolation and redacted logs", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--daemon", type=Path, default=HERE.parent / "target/debug/vanta-daemon")
    parser.add_argument("--electron-client", type=Path, default=REPO / "desktop/dist-electron/daemon.js")
    args = parser.parse_args()
    run(args.daemon.resolve(strict=True), args.electron_client.resolve(strict=True))
