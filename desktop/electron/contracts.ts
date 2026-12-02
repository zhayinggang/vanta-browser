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
export interface ProfilePreferences {
  schema_version: 1;
  languages?: string[] | null;
  /** A supported macOS IANA time zone, such as Asia/Tokyo. */
  timezone?: string | null;
  /** proxy_only requires a proxy. disabled closes the browser's P2P network path. */
  webrtc_policy?: "default" | "proxy_only" | "disabled" | null;
  /** Optional Vanta product identity. The platform and Chromium major must match the running build. */
  user_agent?: ProfileUserAgent | null;
  /** Limits CSS local() and permission-gated Local Font Access. An empty array blocks both. */
  font_families?: string[] | null;
}
export interface ProfileUserAgent {
  product_version: string;
  platform: "macOS" | "Windows";
  chromium_major: number;
}
export interface ProfileProxy {
  scheme: "http" | "https" | "socks5";
  host: string;
  port: number;
  username?: string | null;
  password?: string | null;
}
/** Replace local fingerprint and proxy settings at the next launch. Omitted fields are cleared. */
export interface ProfileRuntimeInput {
  fingerprint?: ProfilePreferences | null;
  proxy?: ProfileProxy | null;
}
export type Request =
  | { method: "state" | "syncNow" }
  | { method: "startProfile" | "stopProfile" | "profileStatus"; profileId: string }
  | { method: "setProfileRuntime"; profileId: string; input: ProfileRuntimeInput }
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
  setProfileRuntime(profileId: string, input: ProfileRuntimeInput): Promise<Reply>;
  onOpenAccount(listener: () => void): () => void;
}
