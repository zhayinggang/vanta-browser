export type SyncPhase = "synced" | "syncing" | "offline_pending" | "failed";
export interface SyncState {
  phase: SyncPhase;
  pending: number;
  lastSuccessMs: number | null;
}
export interface ProfileSummary {
  id: string;
  name: string;
  bookmarkMode: "account_shared" | "profile_isolated";
}
export interface Snapshot {
  account: string | null;
  profiles: ProfileSummary[];
  sync: SyncState | null;
}
export type LoginInput =
  | { method: "password"; account: string; password: string }
  | { method: "otp"; target: string; code: string };
export type Request =
  | { method: "state" | "syncNow" }
  | { method: "login"; input: LoginInput }
  | { method: "requestOtp"; target: string }
  | { method: "logout"; clearLocalData: boolean };
export type Failure = "unavailable" | "unauthorized" | "invalid_argument" | "sync_failed";
export type Reply = { ok: true; state: Snapshot } | { ok: false; error: Failure };
export interface DesktopApi {
  state(): Promise<Reply>;
  login(input: LoginInput): Promise<Reply>;
  requestOtp(target: string): Promise<Reply>;
  logout(clearLocalData: boolean): Promise<Reply>;
  syncNow(): Promise<Reply>;
}
