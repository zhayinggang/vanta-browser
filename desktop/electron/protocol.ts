import type { Failure, LoginInput, ProfileProcess, ProfileSummary, Reply, Snapshot, SyncState } from "./contracts";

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
