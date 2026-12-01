import type { Failure, LoginInput, ProfileSummary, Reply, Snapshot, SyncState } from "./contracts";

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
export function decodeReply(v: unknown): Reply {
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
  return { ok: true, state };
}
