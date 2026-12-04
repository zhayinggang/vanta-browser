export type SyncPhase = "synced" | "syncing" | "offline_pending" | "failed";
export interface SyncState {
  phase: SyncPhase;
  pending: number;
  lastSuccessMs: number | null;
  awaitingInitialChoice?: boolean;
}
export type AuthStatus = "signed_out" | "active" | "revoked";
export interface AuthState {
  account: string | null;
  authStatus: AuthStatus;
}
export interface SyncStatusEvent {
  scopeId: string;
  state: SyncState | null;
  awaitingInitialChoice?: boolean;
  revision?: number;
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
  authStatus?: AuthStatus;
}
export type LoginInput =
  | { method: "password"; account: string; password: string }
  | { method: "otp"; target: string; code: string };
export interface ProfilePreferences {
  schema_version: 1;
  languages?: string[] | null;
  /** A canonical IANA time zone supported by the host, such as Asia/Tokyo. */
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
export type CloudPlatform = "windows" | "macos" | "android";
/** Versioned server configuration. Local renderer startup settings use ProfilePreferences. */
export interface CloudFingerprint {
  schema_version: 1;
  template_id?: string;
  profile_seed?: string;
  user_agent?: string;
  languages?: string[];
  timezone?: string;
  platform?: CloudPlatform;
  locale_source?: "template" | "proxy_region" | "manual";
  webrtc_policy?: "default" | "proxy_only" | "disabled";
  screen?: { width: number; height: number; device_pixel_ratio: number; available_width?: number; available_height?: number };
  client_hints?: { platform?: string; platform_version?: string; architecture?: string; mobile?: boolean; brands?: { brand: string; version: string }[] };
  graphics?: { canvas_template?: string; webgl_vendor?: string; webgl_renderer?: string; webgpu_template?: string };
  audio_template?: string;
  hardware?: { logical_cores?: number; device_memory_gib?: number; max_touch_points?: number };
  font_families?: string[];
  location?: { latitude: number; longitude: number };
  media_devices?: { kind: "audioinput" | "audiooutput" | "videoinput"; device_id: string }[];
}
export interface CloudProfile extends ProfileSummary {
  fingerprint: CloudFingerprint;
  hasProxy: boolean;
  updatedAt?: string;
}
export interface ProfileTemplateInput {
  name: string;
  fingerprint: CloudFingerprint;
}
export interface ProfileTemplate extends ProfileTemplateInput {
  id: string;
  createdAt?: string;
}
export interface CloudProfileInput extends ProfileTemplateInput {
  id?: string;
  bookmarkMode: ProfileSummary["bookmarkMode"];
  proxy: ProfileProxy | null;
}
export interface BookmarkNode {
  id: string;
  parentId: string | null;
  rootKind: "bookmark_bar" | "other" | null;
  nodeType: "folder" | "url";
  title: string;
  url: string | null;
  rankKey: string;
}
export type InitialBookmarkChoice = "merge" | "overwrite";
export interface ExtensionPackage {
  crxId: string;
  version: string;
  sha256: string;
}
export interface ExtensionAssignmentInput {
  id?: string;
  crxId: string;
  version: string;
  scope: "global" | "profile";
  targetProfileId: string | null;
  enabled: boolean;
  autoUpdate: boolean;
}
export interface ExtensionAssignment extends ExtensionAssignmentInput, ExtensionPackage { id: string }
export interface StagedExtension {
  kind: "unpacked" | "crx";
  version: string;
  extensionId: string;
  sha256: string;
}

export type CloudRequest =
  | { method: "listProfiles" | "listProfileTemplates" | "listExtensionPackages" }
  | { method: "getProfile" | "deleteProfile"; profileId: string }
  | { method: "saveProfile"; input: CloudProfileInput }
  | { method: "saveProfileTemplate"; input: ProfileTemplateInput }
  | { method: "generateProfile"; platform: CloudPlatform; templateId?: string }
  | { method: "getBookmarkTree" | "listExtensions"; profileId?: string }
  | { method: "resolveInitialBookmarks"; profileId?: string; choice: InitialBookmarkChoice }
  | { method: "uploadExtension"; path: string; expectedAccount?: string }
  | { method: "favoriteExtension"; crxId: string }
  | { method: "saveExtensionAssignment"; input: ExtensionAssignmentInput }
  | { method: "deleteExtensionAssignment"; assignmentId: string }
  | { method: "stageProfileExtension"; profileId: string; assignmentId: string };
export type McpAccess = "read" | "control";
export interface McpSelection {
  access: McpAccess | null;
  profiles: Pick<ProfileSummary, "id" | "name">[];
  authGeneration: number;
}
export interface DesktopSettings {
  origin: string | null;
  storageKey: string;
  workspace: string;
  authGeneration: number;
  access: McpAccess | null;
  profileIds: string[];
}
export interface McpConfig {
  mcpServers: { vanta: { command: string; args: ["mcp"]; env: { VANTA_IPC_DIR: string; VANTA_MCP_TOKEN: string } } };
}
export type SettingsReply = { ok: true; state: Snapshot; settings: DesktopSettings; mcpConfig?: McpConfig } | FailedReply;
export interface DiagnosticsExport {
  /** Relative to the host's private Vanta IPC directory. */
  pathSummary: string;
  includedReports: number;
  filteredReports: number;
}
export type DiagnosticsReply = { ok: true; diagnostics: DiagnosticsExport } | FailedReply;
export type SettingsRequest =
  | { method: "getDesktopSettings" }
  | { method: "testServer"; origin: string }
  | { method: "setServer"; origin: string | null }
  | ({ method: "setMcpAccess" } & McpSelection);

export type Request = CloudRequest | SettingsRequest
  | { method: "state" }
  | { method: "syncNow"; profileId?: string }
  | { method: "startProfile" | "stopProfile" | "profileStatus"; profileId: string }
  | { method: "setProfileRuntime"; profileId: string; input: ProfileRuntimeInput }
  | { method: "login"; input: LoginInput }
  | { method: "requestOtp"; target: string }
  | { method: "logout"; clearLocalData: boolean };
export type Failure = "unavailable" | "unauthorized" | "invalid_argument" | "sync_failed" | "connection_failed" | "stale_workspace" | "server_required";
export interface ProfileProcess {
  profileId: string;
  status: "running" | "stopped";
  generation: string | null;
  pid: number | null;
  readyMs: number | null;
}
export type FailedReply = { ok: false; error: Failure };
export type Reply = { ok: true; state: Snapshot; process?: ProfileProcess } | FailedReply;
export type ProcessReply = { ok: true; state: Snapshot; process: ProfileProcess } | FailedReply;
export type DataReply<T> = { ok: true; state: Snapshot; data: T } | FailedReply;
export interface DesktopApi {
  exportDiagnostics(): Promise<DiagnosticsReply>;
  getDesktopSettings(): Promise<SettingsReply>;
  testServer(origin: string): Promise<SettingsReply>;
  setServer(origin: string | null): Promise<SettingsReply>;
  setMcpAccess(selection: McpSelection): Promise<SettingsReply>;
  state(): Promise<Reply>;
  login(input: LoginInput): Promise<Reply>;
  requestOtp(target: string): Promise<Reply>;
  logout(clearLocalData: boolean): Promise<Reply>;
  syncNow(profileId?: string): Promise<Reply>;
  startProfile(profileId: string): Promise<ProcessReply>;
  stopProfile(profileId: string): Promise<ProcessReply>;
  profileStatus(profileId: string): Promise<ProcessReply>;
  setProfileRuntime(profileId: string, input: ProfileRuntimeInput): Promise<Reply>;
  listProfiles(): Promise<DataReply<ProfileSummary[]>>;
  getProfile(profileId: string): Promise<DataReply<CloudProfile>>;
  saveProfile(input: CloudProfileInput): Promise<DataReply<ProfileSummary>>;
  deleteProfile(profileId: string): Promise<Reply>;
  listProfileTemplates(): Promise<DataReply<ProfileTemplate[]>>;
  saveProfileTemplate(input: ProfileTemplateInput): Promise<DataReply<ProfileTemplate>>;
  generateProfile(platform: CloudPlatform, templateId?: string): Promise<DataReply<CloudFingerprint>>;
  getBookmarkTree(profileId?: string): Promise<DataReply<BookmarkNode[]>>;
  resolveInitialBookmarks(choice: InitialBookmarkChoice, profileId?: string): Promise<Reply>;
  listExtensionPackages(): Promise<DataReply<ExtensionPackage[]>>;
  listExtensions(profileId?: string): Promise<DataReply<ExtensionAssignment[]>>;
  uploadExtension(): Promise<DataReply<ExtensionPackage>>;
  favoriteExtension(crxId: string): Promise<DataReply<ExtensionPackage>>;
  saveExtensionAssignment(input: ExtensionAssignmentInput): Promise<DataReply<ExtensionAssignment>>;
  deleteExtensionAssignment(assignmentId: string): Promise<Reply>;
  stageProfileExtension(profileId: string, assignmentId: string): Promise<DataReply<StagedExtension>>;
  onAuthStateChanged(listener: (state: AuthState) => void): () => void;
  onSyncStatusChanged(listener: (event: SyncStatusEvent) => void): () => void;
  onOpenAccount(listener: () => void): () => void;
}
