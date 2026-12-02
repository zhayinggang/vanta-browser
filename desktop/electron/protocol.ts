import type { Failure, LoginInput, ProfilePreferences, ProfileProcess, ProfileProxy, ProfileSummary, ProfileUserAgent, Reply, Request, Snapshot, SyncState } from "./contracts";

function record(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null;
}
function text(v: unknown): v is string {
  return typeof v === "string" && v.length > 0 && v.length <= 4096;
}
export function loginInput(v: unknown): LoginInput | undefined {
  if (!record(v)) return;
  if (v.method === "password" && text(v.account) && text(v.password))
    return { method: "password", account: v.account, password: v.password };
  if (v.method === "otp" && text(v.target) && typeof v.code === "string" && /^\d{6}$/.test(v.code))
    return { method: "otp", target: v.target, code: v.code };
}
function profile(v: unknown): v is ProfileSummary {
  return record(v) && text(v.id) && text(v.name) &&
    (v.bookmarkMode === "account_shared" || v.bookmarkMode === "profile_isolated");
}
function sync(v: unknown): v is SyncState {
  return record(v) && ["synced", "syncing", "offline_pending", "failed"].includes(String(v.phase)) &&
    typeof v.pending === "number" && Number.isSafeInteger(v.pending) && v.pending >= 0 &&
    (v.lastSuccessMs === null || (typeof v.lastSuccessMs === "number" && Number.isSafeInteger(v.lastSuccessMs)));
}
export function profileId(v: unknown): string | undefined {
  if (typeof v === "string" && /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(v)
      && v !== "00000000-0000-0000-0000-000000000000") return v.toLowerCase();
}
function fields(v: unknown, allowed: string[]): v is Record<string, unknown> {
  return record(v) && !Array.isArray(v) && Object.keys(v).every(key => allowed.includes(key));
}
function userAgentIdentity(v: unknown): ProfileUserAgent | undefined {
  if (!fields(v, ["product_version", "platform", "chromium_major"])) return;
  const { product_version, platform, chromium_major } = v;
  if (typeof product_version !== "string" || product_version.length > 32 ||
      !/^(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){0,3}$/.test(product_version) ||
      (platform !== "macOS" && platform !== "Windows") ||
      typeof chromium_major !== "number" || !Number.isSafeInteger(chromium_major) ||
      chromium_major < 1) return;
  return { product_version, platform, chromium_major };
}
function runtimePreferences(v: unknown): ProfilePreferences | undefined {
  if (!fields(v, ["schema_version", "languages", "timezone", "webrtc_policy", "user_agent", "font_families"]) ||
      v.schema_version !== 1) return;
  const { languages, timezone, webrtc_policy, font_families } = v;
  if (languages != null && (!Array.isArray(languages) || languages.length < 1 || languages.length > 8 ||
      !languages.every(tag => typeof tag === "string" && tag.length <= 35 && /^[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*$/.test(tag)))) return;
  if (timezone != null && (typeof timezone !== "string" || timezone.length > 64 ||
      !/^(?:UTC|[A-Za-z0-9_+-]+(?:\/[A-Za-z0-9_+-]+)+)$/.test(timezone))) return;
  if (webrtc_policy != null && webrtc_policy !== "default" &&
      webrtc_policy !== "proxy_only" && webrtc_policy !== "disabled") return;
  const user_agent = v.user_agent == null ? v.user_agent : userAgentIdentity(v.user_agent);
  if (v.user_agent != null && user_agent === undefined) return;
  if (font_families != null && (!Array.isArray(font_families) || font_families.length > 64 ||
      !font_families.every(family => typeof family === "string" && family.trim() &&
          Buffer.byteLength(family, "utf8") <= 128 && !/[\x00-\x1f\x7f-\x9f]/.test(family)))) return;
  return {
    schema_version: 1, languages, timezone, webrtc_policy,
    ...(user_agent === undefined ? {} : { user_agent }),
    ...(font_families === undefined ? {} : { font_families }),
  };
}
function proxyConfig(v: unknown): ProfileProxy | undefined {
  if (!fields(v, ["scheme", "host", "port", "username", "password"])) return;
  const { scheme, host, port, username, password } = v;
  if ((scheme !== "http" && scheme !== "https" && scheme !== "socks5") ||
      typeof host !== "string" || host.length < 1 || host.length > 253 ||
      typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65535) return;
  if ((username == null) !== (password == null) ||
      (username != null && (typeof username !== "string" || username.length > 1024)) ||
      (password != null && (typeof password !== "string" || password.length > 1024)) ||
      (scheme === "socks5" && username != null)) return;
  return { scheme, host, port, username, password };
}
export function runtimeRequest(v: unknown): Request | undefined {
  if (!fields(v, ["profileId", "input"])) return;
  const id = profileId(v.profileId);
  if (!id || !fields(v.input, ["fingerprint", "proxy"])) return;
  const fingerprint = v.input.fingerprint == null ? null : runtimePreferences(v.input.fingerprint);
  const proxy = v.input.proxy == null ? null : proxyConfig(v.input.proxy);
  if (fingerprint === undefined || proxy === undefined ||
      (fingerprint?.webrtc_policy === "proxy_only" && proxy === null)) return;
  return { method: "setProfileRuntime", profileId: id, input: { fingerprint, proxy } };
}
function processInfo(v: unknown, expected: string): ProfileProcess {
  if (!record(v) || v.profileId !== expected) throw Error("unexpected profile");
  if (v.status === "stopped" && v.pid === null && v.generation === null && v.readyMs === null)
    return { profileId: expected, status: "stopped", pid: null, generation: null, readyMs: null };
  const generation = profileId(v.generation);
  if (v.status !== "running" || !generation || typeof v.pid !== "number" || !Number.isSafeInteger(v.pid)
      || v.pid <= 0 || typeof v.readyMs !== "number" || !Number.isSafeInteger(v.readyMs) || v.readyMs < 0)
    throw Error("invalid process state");
  return { profileId: expected, status: "running", pid: v.pid, generation, readyMs: v.readyMs };
}
export function decodeReply(v: unknown, expectedProfile?: string): Reply {
  if (record(v) && v.ok === false) {
    const errors: Failure[] = ["unauthorized", "unavailable", "invalid_argument", "sync_failed"];
    if (errors.some(e => e === v.error)) return { ok: false, error: v.error as Failure };
  }
  if (!record(v) || v.ok !== true || !record(v.state)) throw Error("invalid reply");
  const s = v.state;
  if (!(s.account === null || text(s.account)) || !Array.isArray(s.profiles) || !s.profiles.every(profile)
      || !(s.sync === null || sync(s.sync))) throw Error("invalid snapshot");
  if (s.account === null && (s.profiles.length || s.sync)) throw Error("unexpected account data");
  const state: Snapshot = {
    account: s.account,
    profiles: s.profiles.map(({ id, name, bookmarkMode }) => ({ id, name, bookmarkMode })),
    sync: s.sync && { phase: s.sync.phase, pending: s.sync.pending, lastSuccessMs: s.sync.lastSuccessMs },
  };
  return expectedProfile ? { ok: true, state, process: processInfo(v.process, expectedProfile) } : { ok: true, state };
}
