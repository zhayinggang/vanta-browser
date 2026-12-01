import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { lstat, readFile } from "node:fs/promises";
import { createConnection } from "node:net";
import { join } from "node:path";
import type { Reply, Request } from "./contracts";
import { decodeReply } from "./protocol";

async function endpoint(directory: string) {
  const keyPath = join(directory, "daemon.key");
  const socketPath = join(directory, "daemon.sock");
  if (process.platform !== "win32") {
    const [dir, key, socket] = await Promise.all([lstat(directory), lstat(keyPath), lstat(socketPath)]);
    const uid = process.getuid!();
    if (!dir.isDirectory() || !key.isFile() || !socket.isSocket() ||
        [dir, key, socket].some(entry => entry.uid !== uid || (entry.mode & 0o077) !== 0))
      throw Error("untrusted endpoint");
  }
  const key = await readFile(keyPath);
  if (key.length !== 32) throw Error("invalid daemon key");
  const suffix = createHash("sha256").update(directory).digest("hex").slice(0, 24);
  const path = process.platform === "win32" ? "\\\\.\\pipe\\vanta-" + suffix : socketPath;
  return { path, key };
}

export async function callDaemon(directory: string, request: Request): Promise<Reply> {
  try {
    const { path, key } = await endpoint(directory);
    const nonce = randomBytes(32).toString("hex");
    const proof = createHmac("sha256", key).update("vanta-daemon-v1:" + nonce).digest();
    key.fill(0);
    return await new Promise<Reply>((resolve, reject) => {
      const socket = createConnection(path);
      let verified = false;
      let buffer = Buffer.alloc(0);
      const timer = setTimeout(() => socket.destroy(Error("timeout")), 5000);
      socket.on("connect", () => socket.write(JSON.stringify({ hello: 1, nonce }) + "\n"));
      socket.on("data", (chunk: Buffer) => {
        try {
          if (buffer.length + chunk.length > 1024 * 1024) throw Error("oversized frame");
          buffer = Buffer.concat([buffer, chunk]);
          const newline = buffer.indexOf(10);
          if (newline === -1) return;
          if (newline !== buffer.length - 1) throw Error("unexpected frames");
          const msg = JSON.parse(buffer.subarray(0, newline).toString("utf8"));
          buffer = Buffer.alloc(0);
          if (!verified) {
            if (typeof msg?.proof !== "string" || !/^[a-f0-9]{64}$/.test(msg.proof) ||
                !timingSafeEqual(proof, Buffer.from(msg.proof, "hex"))) throw Error("untrusted daemon");
            verified = true;
            socket.write(JSON.stringify({ id: nonce, request }) + "\n");
          } else {
            if (msg?.id !== nonce) throw Error("invalid request id");
            resolve(decodeReply(msg));
            socket.destroy();
          }
        } catch { socket.destroy(Error("invalid daemon response")); }
      });
      socket.on("error", reject);
      socket.on("close", () => { clearTimeout(timer); reject(Error("daemon closed")); });
    });
  } catch { return { ok: false, error: "unavailable" }; }
}
