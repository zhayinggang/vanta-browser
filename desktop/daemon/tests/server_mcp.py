"""Exercise the released stdio and Electron IPC entry points against two TLS origins."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager, ExitStack
from pathlib import Path
from queue import Queue
from threading import Thread
import argparse
import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "chromium-patches/tests"))
from bookmark_bridge import fixture_certificate

ELECTRON = ROOT / "desktop/dist-electron/daemon.js"
READ = {"list_profiles", "profile_status", "sync_status"}


@contextmanager
def database(path):
    with closing(sqlite3.connect(path)) as connection, connection:
        yield connection


def host(stack, cert, key, healthy=True):
    # Node ships its own TLS 1.3 even on Macs with Xcode's LibreSSL Python.
    js = """
const fs = require("node:fs");
const server = require("node:https").createServer({
  cert: fs.readFileSync(process.argv[1]), key: fs.readFileSync(process.argv[2]), minVersion: "TLSv1.3"
}, (req, res) => {
  fs.appendFileSync(process.argv[3], JSON.stringify([req.url, req.headers.authorization ?? null]) + "\\n");
  res.end(process.argv[4] === "ok" ? JSON.stringify({status:"ok"}) : "unrelated application");
});
server.listen(0, "127.0.0.1", () => console.log(server.address().port));
process.stdin.resume().on("end", () => { server.close(); server.closeAllConnections(); });
"""
    log = cert.parent / (str(uuid4()) + ".requests")
    process = subprocess.Popen(["node", "-e", js, cert, key, log, "ok" if healthy else "wrong"],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    stack.callback(close, process)
    port = int(process.stdout.readline())
    return f"https://127.0.0.1:{port}", log


def close(child):
    if child.poll() is None:
        child.stdin.close()
        try:
            child.wait(timeout=10)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
            raise


def admin(root, method, workspace=None, **fields):
    # Use the compiled application transport, including mutual authentication and reply projection.
    script = """const p=JSON.parse(require("node:fs").readFileSync(0));
require(process.argv[1]).callDaemon(p.root,p.request,p.workspace).then(r=>process.stdout.write(JSON.stringify(r)));"""
    raw = subprocess.check_output(["node", "-e", script, ELECTRON], input=json.dumps({
        "root": str(root), "request": dict(method=method, **fields),
        **({"workspace": workspace} if workspace is not None else {}),
    }).encode(), timeout=55)
    return json.loads(raw)


class Mcp:
    def __init__(self, stack, config, modern=False):
        self.modern = modern
        self.child = subprocess.Popen([config["command"], *config["args"]], env=dict(os.environ, **config["env"]),
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        stack.callback(close, self.child)
        self.lines = Queue()

        def read():
            for line in self.child.stdout:
                self.lines.put(line)
            self.lines.put(None)

        Thread(target=read, daemon=True).start()
        self.seq = 0
        if modern:
            result = self.request("server/discover", {})
            assert result["capabilities"]["tools"] is not None
        else:
            hello = self.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                                "clientInfo": {"name": "acceptance", "version": "1"}})
            assert hello["protocolVersion"] == "2025-11-25"
            self.send({"method": "notifications/initialized"})

    def send(self, fields):
        self.child.stdin.write(json.dumps({"jsonrpc": "2.0", **fields}) + "\n")
        self.child.stdin.flush()

    def request(self, method, params):
        if self.modern:
            params["_meta"] = {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                               "io.modelcontextprotocol/clientCapabilities": {},
                               "io.modelcontextprotocol/clientInfo": {"name": "acceptance", "version": "1"}}
        self.seq += 1
        self.send({"id": self.seq, "method": method, "params": params})
        line = self.lines.get(timeout=15)
        assert line, f"MCP closed during {method}"
        reply = json.loads(line)
        assert reply.get("id") == self.seq and "result" in reply, (method, reply.get("error"))
        return reply["result"]

    def tools(self):
        return {tool["name"] for tool in self.request("tools/list", {})["tools"]}

    def call(self, name, **args):
        return self.request("tools/call", {"name": name, "arguments": args})


def run(daemon):
    with ExitStack() as stack:
        temp = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="vt-mcp-", dir="/tmp" if os.name == "posix" else None)))
        root = temp / "ipc"
        ca, cert, key = fixture_certificate(temp)
        a, traffic_a = host(stack, cert, key)
        b, traffic_b = host(stack, cert, key)
        broken, _ = host(stack, cert, key, healthy=False)
        supplied_kernel = os.environ.get("VANTA_BROWSER_BIN")
        if supplied_kernel:
            kernel = Path(supplied_kernel).resolve(strict=True)
        else:
            kernel = temp / ("kernel.exe" if os.name == "nt" else "kernel")
            subprocess.run(["rustc", HERE / "fixture/kernel.rs", "-o", kernel], check=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("VANTA_")}
        env.update(VANTA_IPC_DIR=str(root), VANTA_API_CA_CERT=str(ca),
                   VANTA_BROWSER_BIN=str(kernel), VANTA_BROWSER_MODE="custom")

        def start():
            child = subprocess.Popen([daemon, "--parent-stdio"], env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
            stack.callback(close, child)
            for _ in range(55):
                if admin(root, "getDesktopSettings")["ok"]:
                    return child
                assert child.poll() is None, "daemon stopped before publishing IPC"
                time.sleep(.08)
            raise TimeoutError("daemon startup")

        process = start()
        settings = admin(root, "getDesktopSettings")["settings"]
        active = settings["workspace"]
        assert settings["origin"] is None and settings["access"] is None
        assert admin(root, "setServer", origin=None)["error"] == "stale_workspace"
        assert admin(root, "setServer", active)["error"] == "invalid_argument"
        assert admin(root, "setMcpAccess", active, profiles=[], authGeneration=0)["error"] == "invalid_argument"
        assert admin(root, "requestOtp", active, target="local@example.invalid")["error"] == "server_required"
        profile, other = str(uuid4()), str(uuid4())
        selected = [{"id": profile, "name": "Shared"}]

        def grant(level):
            reply = admin(root, "setMcpAccess", active, access=level, profiles=selected, authGeneration=0)
            assert reply["ok"] and reply["settings"]["access"] == level
            return reply.get("mcpConfig", {}).get("mcpServers", {}).get("vanta")

        ro = Mcp(stack, grant("read"))
        assert ro.tools() == READ
        assert ro.call("list_profiles")["structuredContent"]["profiles"] == selected
        assert ro.call("profile_status", profileId=profile)["structuredContent"] == {"profileId": profile, "status": "stopped"}
        assert ro.call("sync_status", profileId=profile)["structuredContent"]["sync"] is None
        assert ro.call("start_profile", profileId=profile)["isError"]
        assert ro.call("profile_status", profileId=other)["isError"]
        assert ro.call("profile_status", profileId=profile, extra=True)["isError"]
        assert ro.call("setServer", origin=b)["isError"]
        config = grant("control")
        control = Mcp(stack, config, modern=True)
        assert ro.child.wait(timeout=5) == 0
        assert control.tools() == READ | {"start_profile", "stop_profile", "sync_now"}
        assert control.call("start_profile", profileId=profile)["structuredContent"]["status"] == "running"
        assert control.call("stop_profile", profileId=profile)["structuredContent"]["status"] == "stopped"
        if supplied_kernel:
            print("PASS authorized MCP start/stop with the supplied custom Chromium binary", flush=True)
        assert "mcpConfig" not in admin(root, "getDesktopSettings", active)
        config = grant("read")
        limited = Mcp(stack, config)
        assert control.child.wait(timeout=5) == 0
        assert limited.tools() == READ and limited.call("start_profile", profileId=profile)["isError"]
        grant(None)
        assert limited.child.wait(timeout=5) == 0
        rejected = subprocess.run([config["command"], *config["args"]], env=dict(os.environ, **config["env"]),
                                  input="", capture_output=True, text=True, timeout=6)
        assert rejected.returncode != 0 and not rejected.stdout
        old = Mcp(stack, grant("read"))
        print("PASS real stdio discovery (2025 and 2026), profile selection, start/stop and revocation", flush=True)

        for bad in ("http://127.0.0.1", a + "/wrong", a + "?token=bad"):
            assert admin(root, "testServer", active, origin=bad)["error"] == "invalid_argument"
        assert admin(root, "setServer", active, origin=broken)["error"] == "connection_failed"
        assert admin(root, "testServer", active, origin=a.replace("127.0.0.1", "localhost"))["error"] == "connection_failed"
        assert admin(root, "getDesktopSettings")["settings"]["workspace"] == active
        assert admin(root, "testServer", active, origin=a + "/api/v1/")["ok"]
        server_a = admin(root, "setServer", active, origin=a + "/api/v1/")["settings"]
        assert old.child.wait(timeout=5) == 0 and server_a["origin"] == a
        assert admin(root, "profileStatus", active, profileId=profile)["error"] == "stale_workspace"
        active = server_a["workspace"]
        ka = root / "servers" / hashlib.sha256(a.encode()).hexdigest()
        kb = root / "servers" / hashlib.sha256(b.encode()).hexdigest()
        account = str(uuid4())
        sql = "SELECT count(*) FROM outbox WHERE account=? AND scope=?"
        with database(ka / "sync.sqlite3") as db:
            db.execute("INSERT INTO outbox(account,scope,payload) VALUES(?,?,?)",
                       (account, profile, json.dumps({"op": "delete", "node_uuid": other})))
        assert admin(root, "startProfile", active, profileId=profile)["ok"]
        server_b = admin(root, "setServer", active, origin=b)["settings"]
        active = server_b["workspace"]
        assert server_b["storageKey"] != server_a["storageKey"]
        assert admin(root, "profileStatus", active, profileId=profile)["process"]["status"] == "stopped"
        with database(kb / "sync.sqlite3") as db:
            assert db.execute(sql, (account, profile)).fetchone() == (0,)
        assert (ka / "local-profiles" / profile).is_dir() and not (kb / "local-profiles" / profile).exists()
        close(process)
        process = start()
        settings = admin(root, "getDesktopSettings")["settings"]
        assert settings["origin"] == b and settings["workspace"] != active
        settings = admin(root, "setServer", settings["workspace"], origin=a)["settings"]
        assert settings["storageKey"] == server_a["storageKey"]
        with database(ka / "sync.sqlite3") as db:
            assert db.execute(sql, (account, profile)).fetchone() == (1,)
        local = admin(root, "setServer", settings["workspace"], origin=None)["settings"]
        assert local["origin"] is None
        with ThreadPoolExecutor(max_workers=2) as pool:
            switches = [pool.submit(admin, root, "setServer", local["workspace"], origin=origin) for origin in (a, b)]
            results = [switch.result() for switch in switches]
        assert sum(reply["ok"] for reply in results) == 1
        assert [r["error"] for r in results if not r["ok"]] == ["stale_workspace"]
        winner = next(r["settings"] for r in results if r["ok"])
        assert admin(root, "getDesktopSettings")["settings"]["workspace"] == winner["workspace"]
        close(process)
        # Emulate an installation from before servers.json, with real pending SQLite operations.
        root = temp / "legacy-ipc"
        root.mkdir(mode=0o700)
        with database(ka / "sync.sqlite3") as source, database(root / "sync.sqlite3") as target:
            source.backup(target)
        env.update(VANTA_IPC_DIR=str(root), VANTA_API_BASE_URL=a + "/api/v1")
        process = start()
        legacy = admin(root, "getDesktopSettings")["settings"]
        assert legacy["origin"] == a and legacy["storageKey"] == "legacy"
        switched = admin(root, "setServer", legacy["workspace"], origin=b)["settings"]
        with database(root / "servers" / switched["storageKey"] / "sync.sqlite3") as db:
            assert db.execute(sql, (account, profile)).fetchone() == (0,)
        close(process)
        start()
        restored = admin(root, "getDesktopSettings")["settings"]
        assert restored["origin"] == b
        original = admin(root, "setServer", restored["workspace"], origin=a)["settings"]
        assert original["storageKey"] == "legacy"
        with database(root / "sync.sqlite3") as db:
            assert db.execute(sql, (account, profile)).fetchone() == (1,)
        for log in (traffic_a, traffic_b):
            probes = [json.loads(line) for line in log.read_text().splitlines()]
            assert probes and all(path == "/healthz" and auth is None for path, auth in probes)
        print("PASS anonymous TLS probe, concurrent switches, same-ID A/B isolation, offline queue and restart recovery")
        print("PASS legacy data upgrade and saved user choice overriding deployment defaults")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--daemon", type=Path, default=HERE.parent / "target/debug" / ("vanta-daemon.exe" if os.name == "nt" else "vanta-daemon"))
    run(parser.parse_args().daemon.resolve())
