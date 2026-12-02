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
  | { method: "startProfile" | "stopProfile" | "profileStatus"; profileId: string }
  | { method: "login"; input: LoginInput }
  | { method: "requestOtp"; target: string }
  | { method: "logout"; clearLocalData: boolean };
export type Failure = "unavailable" | "unauthorized" | "invalid_argument" | "sync_failed";
export interface ProfileProcess {
  profileId: string;
  status: "running" | "stopped";
  generation: string | null;
  pid: number | null;
  readyMs: number | null;
}
type FailedReply = { ok: false; error: Failure };
export type Reply = { ok: true; state: Snapshot; process?: ProfileProcess } | FailedReply;
export type ProcessReply = { ok: true; state: Snapshot; process: ProfileProcess } | FailedReply;
export interface DesktopApi {
  state(): Promise<Reply>;
  login(input: LoginInput): Promise<Reply>;
  requestOtp(target: string): Promise<Reply>;
  logout(clearLocalData: boolean): Promise<Reply>;
  syncNow(): Promise<Reply>;
  startProfile(profileId: string): Promise<ProcessReply>;
  stopProfile(profileId: string): Promise<ProcessReply>;
  profileStatus(profileId: string): Promise<ProcessReply>;
  onOpenAccount(listener: () => void): () => void;
}
