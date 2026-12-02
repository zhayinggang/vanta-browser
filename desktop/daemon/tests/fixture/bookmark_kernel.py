#!/usr/bin/env python3
"""Private pipe peer for exercising the daemon's native bookmark import."""
import json
import os
import sys


def send(frame):
    print(json.dumps(frame), flush=True)


generation = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--vanta-launch-id="))
# A Windows stdio launcher forwards the process id the daemon spawned.
pid = int(os.environ.get("VANTA_KERNEL_PID", os.getpid()))
send({"hello": generation, "pid": pid})
runtime = json.loads(sys.stdin.readline())
ready = {"ready": generation, "pid": pid, "bookmarkBridgeVersion": 1}
if runtime["runtime"].get("fingerprint"):
    ready["fingerprintVersion"] = 1
for key in ("webrtcPolicyVersion", "cssLocalFontPolicyVersion"):
    if key in runtime:
        ready[key] = runtime[key]
send(ready)
bar = "e1cb01f8-2a13-42a9-8b0a-96c17b409bd1"
other = "91864bba-24b9-43fd-a653-a98d5fed58a2"
leaf = "9d47f6fb-2ce3-4079-a98a-eb8b1a02f038"
for line in sys.stdin:
    frame = json.loads(line)
    if frame["kind"] == "prepare":
        nodes = [
            {"uuid": bar, "parent": None, "root": "bookmark_bar", "title": "Bar", "url": None},
            {"uuid": other, "parent": None, "root": "other", "title": "Other", "url": None},
            {"uuid": leaf, "parent": bar, "root": None, "title": "Native before import",
             "url": "https://bookmark-fixture.example.invalid/import"},
        ]
        send({"generation": generation, "pid": pid,
              "bookmark": {"binding": frame["binding"], "kind": "snapshot", "nodes": nodes}})
