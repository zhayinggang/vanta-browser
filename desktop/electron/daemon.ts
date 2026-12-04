import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { lstat, readFile } from "node:fs/promises";
import { createConnection } from "node:net";
import { join } from "node:path";
import type { DesktopSettings, DiagnosticsReply, FailedReply, McpConfig, Reply, Request, SyncStatusEvent } from "./contracts";
import { decodeCloudData, decodeDiagnosticsReply, decodeSettings, decodeMcpConfig, decodeReply, decodeSyncEvents } from "./protocol";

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

type DaemonRequest = Request | { method: "pollAccount" };
type TransportRequest = DaemonRequest | { method: "exportDiagnostics" };
type DaemonReply = Reply & { settings?: DesktopSettings; mcpConfig?: McpConfig; openAccount?: boolean; syncEvents?: SyncStatusEvent[]; data?: ReturnType<typeof decodeCloudData> };

function replyTimeout(method: TransportRequest["method"]): number {
  switch (method) {
    case "state": case "pollAccount": case "profileStatus": return 5000;
    case "uploadExtension": case "favoriteExtension": return 60000;
    case "stageProfileExtension": return 180000;
    default: return 45000;
  }
}

export function decodeDaemonReply(raw: Record<string, unknown>, request: DaemonRequest): DaemonReply {
  const processProfile = request.method === "startProfile" || request.method === "stopProfile" || request.method === "profileStatus"
    ? request.profileId : undefined;
  const reply = decodeReply(raw, processProfile);
  if (!reply.ok) return reply;
  if (request.method === "getDesktopSettings" || request.method === "testServer" ||
      request.method === "setServer" || request.method === "setMcpAccess") {
    const settings = decodeSettings(raw.settings);
    const config = request.method === "setMcpAccess" && request.access !== null ? decodeMcpConfig(raw.mcpConfig) : undefined;
    return { ...reply, settings, ...(config && { mcpConfig: config }) };
  }
  if (request.method === "pollAccount") {
    return { ...reply, openAccount: raw.openAccount === true,
      syncEvents: reply.state.account === null ? [] : decodeSyncEvents(raw.syncEvents) };
  }
  const data = decodeCloudData(request.method, raw.data);
  if (data === undefined) return reply;
  if (reply.state.account === null) throw Error("unexpected cloud data");
  const expectedId = request.method === "getProfile" ? request.profileId : request.method === "saveProfile" ? request.input.id : undefined;
  if (expectedId !== undefined && !("id" in data && data.id === expectedId))
    throw Error("unexpected profile");
  return { ...reply, data };
}

export function callDaemon(directory: string, request: DaemonRequest, workspace?: string): Promise<DaemonReply> {
  return exchange(directory, request, raw => decodeDaemonReply(raw, request), workspace);
}

export function exportDiagnostics(directory: string, workspace?: string): Promise<DiagnosticsReply> {
  return exchange(directory, { method: "exportDiagnostics" }, decodeDiagnosticsReply, workspace);
}

async function exchange<T>(directory: string, request: TransportRequest, decode: (raw: Record<string, unknown>) => T,
    workspace?: string): Promise<T | FailedReply> {
  try {
    const { path, key } = await endpoint(directory);
    const nonce = randomBytes(32).toString("hex");
    const proof = createHmac("sha256", key).update("vanta-daemon-v1:" + nonce).digest();
    return await new Promise<T | FailedReply>((resolve, reject) => {
      const socket = createConnection(path);
      let verified = false;
      let chunks: Buffer[] = [];
      let queuedBytes = 0;
      const timer = setTimeout(() => socket.destroy(Error("timeout")), replyTimeout(request.method));
      socket.on("connect", () => socket.write(JSON.stringify({ hello: 1, mutual: 1, nonce }) + "\n"));
      socket.on("data", (chunk: Buffer) => {
        try {
          queuedBytes += chunk.length;
          if (queuedBytes > (verified ? 16 * 1024 * 1024 : 4096)) throw Error("oversized frame");
          chunks.push(chunk);
          const newline = chunk.indexOf(10);
          if (newline === -1) return;
          if (newline !== chunk.length - 1) throw Error("unexpected frames");
          const msg = JSON.parse(Buffer.concat(chunks, queuedBytes).subarray(0, queuedBytes - 1).toString("utf8"));
          chunks = [];
          queuedBytes = 0;
          if (!verified) {
            if (typeof msg?.proof !== "string" || !/^[a-f0-9]{64}$/.test(msg.proof) ||
                !timingSafeEqual(proof, Buffer.from(msg.proof, "hex"))) throw Error("untrusted daemon");
            verified = true;
            if (msg.challenge !== undefined && (typeof msg.challenge !== "string" || !/^[a-f0-9]{32}$/.test(msg.challenge)))
              throw Error("invalid challenge");
            if (request.method !== "state" && !msg.challenge) throw Error("daemon lacks mutual authentication");
            const clientProof = msg.challenge && createHmac("sha256", key)
              .update("vanta-client-v1:" + nonce + ":" + msg.challenge).digest("hex");
            const envelope = JSON.stringify({ id: nonce, request, clientProof, workspace }) + "\n";
            if (Buffer.byteLength(envelope) > 65536) {
              resolve({ ok: false, error: "invalid_argument" });
              socket.destroy();
              return;
            }
            socket.write(envelope);
          } else {
            if (msg?.id !== nonce) throw Error("invalid request id");
            resolve(decode(msg));
            socket.destroy();
          }
        } catch { socket.destroy(Error("invalid daemon response")); }
      });
      socket.on("error", reject);
      socket.on("close", () => { clearTimeout(timer); reject(Error("daemon closed")); });
    }).finally(() => key.fill(0));
  } catch { return { ok: false, error: "unavailable" }; }
}
