import type {
  BookmarkNode, CloudFingerprint, CloudProfile, ExtensionAssignment, ExtensionAssignmentInput,
  DiagnosticsReply, ExtensionPackage, FailedReply, Failure, LoginInput, ProfilePreferences, ProfileProcess, ProfileProxy, ProfileSummary,
  DesktopSettings, McpConfig, SettingsRequest, ProfileTemplate, ProfileUserAgent, Reply, Request, Snapshot, StagedExtension, SyncState, SyncStatusEvent,
} from "./contracts";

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
  return record(v) && ["synced", "syncing", "offline_pending", "failed"].some(phase => phase === v.phase) &&
    typeof v.pending === "number" && Number.isSafeInteger(v.pending) && v.pending >= 0 &&
    (v.lastSuccessMs === null || nonnegative(v.lastSuccessMs)) &&
    (v.awaitingInitialChoice === undefined || typeof v.awaitingInitialChoice === "boolean");
}
function publicSync({ phase, pending, lastSuccessMs, awaitingInitialChoice }: SyncState): SyncState {
  return { phase, pending, lastSuccessMs, ...(awaitingInitialChoice === undefined ? {} : { awaitingInitialChoice }) };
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
function proxyConfig(v: unknown, localRuntime: boolean): ProfileProxy | undefined {
  if (!fields(v, ["scheme", "host", "port", "username", "password"])) return;
  const { scheme, host, port, username, password } = v;
  if ((scheme !== "http" && scheme !== "https" && scheme !== "socks5") ||
      typeof host !== "string" || host.length < 1 || host.length > 253 ||
      typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65535) return;
  if ((username != null && typeof username !== "string") || (password != null && typeof password !== "string")) return;
  if (localRuntime && ((username == null) !== (password == null) || (username?.length ?? 0) > 1024 ||
      (password?.length ?? 0) > 1024 || (scheme === "socks5" && username != null))) return;
  return { scheme, host, port, username, password };
}
export function runtimeRequest(v: unknown): Request | undefined {
  if (!fields(v, ["profileId", "input"])) return;
  const id = profileId(v.profileId);
  if (!id || !fields(v.input, ["fingerprint", "proxy"])) return;
  const fingerprint = v.input.fingerprint == null ? null : runtimePreferences(v.input.fingerprint);
  const proxy = v.input.proxy == null ? null : proxyConfig(v.input.proxy, true);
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
function decodeFailure(v: unknown): FailedReply | undefined {
  if (record(v) && v.ok === false) {
    const errors: Failure[] = ["unauthorized", "unavailable", "invalid_argument", "sync_failed", "connection_failed", "stale_workspace", "server_required"];
    if (errors.some(e => e === v.error)) return { ok: false, error: v.error as Failure };
  }
}
export function decodeReply(v: unknown, expectedProfile?: string): Reply {
  const failure = decodeFailure(v);
  if (failure) return failure;
  if (!record(v) || v.ok !== true || !record(v.state)) throw Error("invalid reply");
  const s = v.state;
  if (!(s.account === null || text(s.account)) || !Array.isArray(s.profiles) || !s.profiles.every(profile)
      || !(s.sync === null || sync(s.sync))) throw Error("invalid snapshot");
  const authStatus = s.authStatus === undefined ? undefined : option("signed_out", "active", "revoked")(s.authStatus);
  if ((s.account === null && (s.profiles.length || s.sync)) ||
      (authStatus !== undefined && (authStatus === "active") !== (s.account !== null)))
    throw Error("unexpected account data");
  const state: Snapshot = {
    account: s.account,
    profiles: s.profiles.map(({ id, name, bookmarkMode }) => ({ id, name, bookmarkMode })),
    sync: s.sync && publicSync(s.sync),
    ...(authStatus === undefined ? {} : { authStatus }),
  };
  return expectedProfile ? { ok: true, state, process: processInfo(v.process, expectedProfile) } : { ok: true, state };
}

type Projector = (value: unknown) => unknown;
function checked<T>(value: unknown, rule: (value: unknown) => value is T): T {
  if (!rule(value)) throw Error("invalid cloud IPC field");
  return value;
}
function option<T extends string | number>(...values: T[]) {
  return (value: unknown): T => checked(value, (v): v is T => values.some(item => item === v));
}
function sequence<T>(item: (value: unknown) => T) {
  return (value: unknown): T[] => {
    if (!Array.isArray(value)) throw Error("invalid IPC list");
    return value.map(item);
  };
}
function projected(value: unknown, required: Record<string, Projector>, optional: Record<string, Projector>,
    input: boolean) {
  if (!record(value) || Array.isArray(value) || (input && Object.keys(value).some(key =>
    !Object.hasOwn(required, key) && !Object.hasOwn(optional, key)))) throw Error("invalid IPC object");
  return Object.fromEntries([
    ...Object.entries(required).map(([key, parse]) => [key, parse(value[key])]),
    ...Object.entries(optional).filter(([key]) => Object.hasOwn(value, key) && value[key] !== undefined)
      .map(([key, parse]) => [key, parse(value[key])]),
  ]);
}
function numberIn(min: number, max: number, integer = false) {
  return (value: unknown): number => checked(value, (v): v is number =>
    typeof v === "number" && Number.isFinite(v) && min <= v && v <= max && (!integer || Number.isSafeInteger(v)));
}
export function decodeDiagnosticsReply(v: unknown): DiagnosticsReply {
  const failure = decodeFailure(v);
  if (failure) return failure;
  if (!record(v) || v.ok !== true || !record(v.diagnostics)) throw Error("invalid diagnostics reply");
  const { pathSummary } = v.diagnostics;
  const count = numberIn(0, 1000, true);
  const includedReports = count(v.diagnostics.includedReports);
  const filteredReports = count(v.diagnostics.filteredReports);
  if (typeof pathSummary !== "string" ||
      pathSummary.match(/^diagnostics\/vanta-diagnostics-[0-9a-f]{32}\.zip$/)?.[0] !== pathSummary ||
      includedReports + filteredReports > 1000) throw Error("invalid diagnostics summary");
  return { ok: true, diagnostics: { pathSummary, includedReports, filteredReports } };
}
function nonnegative(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}
const shortText = (value: unknown) => checked(value, text);
const boolean = (value: unknown) => checked(value, (v): v is boolean => typeof v === "boolean");
const uuid = (value: unknown) => {
  const id = profileId(value);
  if (!id) throw Error("invalid identifier");
  return id;
};
const platform = option("windows", "macos", "android");
const bookmarkMode = option("account_shared", "profile_isolated");
function positiveInteger(value: unknown) { return numberIn(1, Number.MAX_SAFE_INTEGER, true)(value); }
function positiveNumber(value: unknown) { return numberIn(Number.MIN_VALUE, Number.MAX_VALUE)(value); }

function fingerprint(value: unknown, input: boolean): CloudFingerprint {
  const object = (required: Record<string, Projector>, optional: Record<string, Projector> = {}) =>
    (v: unknown) => projected(v, required, optional, input);
  const string = (v: unknown) => checked(v, (value): value is string => typeof value === "string");
  return object({ schema_version: option(1) }, {
    template_id: uuid, profile_seed: string, user_agent: string, timezone: string,
    languages: sequence(string), platform, locale_source: option("template", "proxy_region", "manual"),
    webrtc_policy: option("default", "proxy_only", "disabled"),
    screen: object({ width: positiveInteger, height: positiveInteger, device_pixel_ratio: positiveNumber },
      { available_width: positiveInteger, available_height: positiveInteger }),
    client_hints: object({}, { platform: string, platform_version: string, architecture: string, mobile: boolean,
      brands: sequence(object({ brand: string, version: string })) }),
    graphics: object({}, { canvas_template: string, webgl_vendor: string, webgl_renderer: string, webgpu_template: string }),
    audio_template: string,
    hardware: object({}, { logical_cores: positiveInteger, device_memory_gib: positiveNumber,
      max_touch_points: v => checked(v, nonnegative) }),
    font_families: sequence(string),
    location: object({ latitude: numberIn(-90, 90), longitude: numberIn(-180, 180) }),
    media_devices: sequence(object({ kind: option("audioinput", "audiooutput", "videoinput"), device_id: string })),
  })(value) as unknown as CloudFingerprint;
}

function crxId(value: unknown): string {
  return checked(value, (v): v is string => typeof v === "string" && /^[a-p]{32}$/.test(v));
}
function version(value: unknown): string {
  return checked(value, (v): v is string => typeof v === "string" && /^(0|[1-9]\d{0,4})(\.(0|[1-9]\d{0,4})){0,3}$/.test(v)
    && v.split(".").every(v => Number(v) <= 65535) && v.split(".").some(v => Number(v) > 0));
}
function sha256(value: unknown): string {
  return checked(value, (v): v is string => typeof v === "string" && /^[0-9a-f]{64}$/.test(v));
}
function assignment(value: unknown, input: true): ExtensionAssignmentInput;
function assignment(value: unknown, input: false): ExtensionAssignment;
function assignment(value: unknown, input: boolean) {
  const common = { crxId, version, scope: option("global", "profile"), enabled: boolean, autoUpdate: boolean,
    targetProfileId: (value: unknown) => value === null ? null : uuid(value) };
  const item = input ? projected(value, common, { id: uuid }, true)
    : projected(value, { ...common, id: uuid, sha256 }, {}, false);
  if ((item.targetProfileId === null) !== (item.scope === "global")) throw Error("invalid extension scope");
  return item;
}

/** Renderer inputs never include a file path, account identifier or storage credentials. */
export function cloudRequest(method: Request["method"], value: unknown): Request | undefined {
  try {
    switch (method) {
      case "listProfiles": case "listProfileTemplates": case "listExtensionPackages":
        if (value === undefined) return { method };
        return;
      case "getProfile": case "deleteProfile":
        return { method, profileId: uuid(value) };
      case "getBookmarkTree": case "syncNow": case "listExtensions":
        return value === undefined ? { method } : { method, profileId: uuid(value) };
      case "saveProfile": {
        if (!fields(value, ["id", "name", "bookmarkMode", "fingerprint", "proxy"])) return;
        const proxy = value.proxy === null ? null : proxyConfig(value.proxy, false);
        if (proxy === undefined) return;
        return { method, input: { ...(value.id === undefined ? {} : { id: uuid(value.id) }), name: shortText(value.name),
          bookmarkMode: bookmarkMode(value.bookmarkMode), fingerprint: fingerprint(value.fingerprint, true), proxy } };
      }
      case "saveProfileTemplate":
        if (fields(value, ["name", "fingerprint"]))
          return { method, input: { name: shortText(value.name), fingerprint: fingerprint(value.fingerprint, true) } };
        return;
      case "generateProfile":
        if (fields(value, ["platform", "templateId"]))
          return { method, platform: platform(value.platform), ...(value.templateId === undefined ? {} : { templateId: uuid(value.templateId) }) };
        return;
      case "resolveInitialBookmarks":
        if (fields(value, ["profileId", "choice"]))
          return { method, choice: option("merge", "overwrite")(value.choice),
            ...(value.profileId === undefined ? {} : { profileId: uuid(value.profileId) }) };
        return;
      case "favoriteExtension": return { method, crxId: crxId(value) };
      case "saveExtensionAssignment": return { method, input: assignment(value, true) };
      case "deleteExtensionAssignment": return { method, assignmentId: uuid(value) };
      case "stageProfileExtension":
        if (fields(value, ["profileId", "assignmentId"]))
          return { method, profileId: uuid(value.profileId), assignmentId: uuid(value.assignmentId) };
        return;
    }
  } catch { return; }
}

const projectedFingerprint = (value: unknown) => fingerprint(value, false);
const summary = { id: uuid, name: shortText, bookmarkMode };
const profileSummary = (value: unknown) => projected(value, summary, {}, false) as unknown as ProfileSummary;
const packageInfo = (value: unknown): ExtensionPackage => projected(value, { crxId, version, sha256 }, {}, false) as unknown as ExtensionPackage;
const template = (value: unknown): ProfileTemplate => projected(value,
  { id: uuid, name: shortText, fingerprint: projectedFingerprint }, { createdAt: shortText }, false) as unknown as ProfileTemplate;
function bookmark(value: unknown): BookmarkNode {
  const nodeType = option("folder", "url");
  const rootKind = option("bookmark_bar", "other");
  return projected(value, { id: uuid, parentId: v => v === null ? null : uuid(v), nodeType,
    rootKind: v => v === null ? null : rootKind(v),
    title: v => checked(v, (s): s is string => typeof s === "string" && !s.includes("\0") && [...s].length <= 4096),
    url: v => v === null ? null : checked(v, (s): s is string => typeof s === "string" && s.length > 0 && !s.includes("\0")),
    rankKey: v => checked(v, (s): s is string => typeof s === "string" && /^[0-9A-Za-z]{16}$/.test(s)),
  }, {}, false) as unknown as BookmarkNode;
}

export function decodeCloudData(method: Request["method"], value: unknown) {
  switch (method) {
    case "listProfiles": return sequence(profileSummary)(value);
    case "saveProfile": return profileSummary(value);
    case "getProfile": return projected(value,
      { ...summary, fingerprint: projectedFingerprint, hasProxy: boolean }, { updatedAt: shortText }, false) as unknown as CloudProfile;
    case "listProfileTemplates": return sequence(template)(value);
    case "saveProfileTemplate": return template(value);
    case "generateProfile": return projectedFingerprint(value);
    case "getBookmarkTree": return sequence(bookmark)(value);
    case "listExtensionPackages": return sequence(packageInfo)(value);
    case "uploadExtension": case "favoriteExtension": return packageInfo(value);
    case "listExtensions": return sequence(v => assignment(v, false))(value);
    case "saveExtensionAssignment": return assignment(value, false);
    case "stageProfileExtension": return projected(value,
      { kind: option("crx", "unpacked"), version, extensionId: crxId, sha256 }, {}, false) as unknown as StagedExtension;
  }
}

export function decodeSyncEvents(value: unknown): SyncStatusEvent[] {
  if (value === undefined) return [];
  return sequence(v => {
    if (!record(v) || !(v.state === null || sync(v.state))) throw Error("invalid sync event");
    const scopeId = v.scopeId === "00000000-0000-0000-0000-000000000000" ? v.scopeId : uuid(v.scopeId);
    return { scopeId, state: v.state && publicSync(v.state),
      ...(v.awaitingInitialChoice === undefined ? {} : { awaitingInitialChoice: boolean(v.awaitingInitialChoice) }),
      ...(v.revision === undefined ? {} : { revision: checked(v.revision, nonnegative) }),
    };
  })(value);
}

export function settingsRequest(method: SettingsRequest["method"], value: unknown): SettingsRequest | undefined {
  if (method === "getDesktopSettings") return value === undefined ? { method } : undefined;
  if (method === "setServer" && value === null) return { method, origin: null };
  if (method === "testServer" || method === "setServer") {
    if (typeof value === "string" && value.trim() && value.length <= 2048) return { method, origin: value.trim() };
    return;
  }
  if (!fields(value, ["access", "profiles", "authGeneration"]) ||
      !(value.access === null || value.access === "read" || value.access === "control") ||
      !nonnegative(value.authGeneration) || !Array.isArray(value.profiles) || value.profiles.length > 128) return;
  const profiles: { id: string; name: string }[] = [];
  for (const item of value.profiles) {
    if (!fields(item, ["id", "name"]) || !profileId(item.id) || !text(item.name)) return;
    profiles.push({ id: profileId(item.id)!, name: item.name });
  }
  return { method, access: value.access, profiles, authGeneration: value.authGeneration };
}

export function decodeSettings(value: unknown): DesktopSettings {
  if (!record(value) || !(value.origin === null || typeof value.origin === "string" && value.origin.startsWith("https://")) ||
      typeof value.storageKey !== "string" || !/^(legacy|local|[a-f0-9]{64})$/.test(value.storageKey) ||
      !profileId(value.workspace) || !nonnegative(value.authGeneration) ||
      !(value.access === null || value.access === "read" || value.access === "control") ||
      !Array.isArray(value.profileIds) || value.profileIds.length > 128) throw Error("invalid desktop settings");
  return { origin: value.origin, storageKey: value.storageKey, workspace: profileId(value.workspace)!,
    authGeneration: value.authGeneration, access: value.access, profileIds: value.profileIds.map(uuid) };
}

export function decodeMcpConfig(value: unknown): McpConfig {
  const entry = record(value) && record(value.mcpServers) && value.mcpServers.vanta;
  if (!record(entry) || !text(entry.command) || !Array.isArray(entry.args) || entry.args.length !== 1 ||
      entry.args[0] !== "mcp" || !record(entry.env) || !text(entry.env.VANTA_IPC_DIR) ||
      typeof entry.env.VANTA_MCP_TOKEN !== "string" || !/^[a-f0-9]{64}$/.test(entry.env.VANTA_MCP_TOKEN))
    throw Error("invalid MCP configuration");
  return { mcpServers: { vanta: { command: entry.command, args: ["mcp"],
    env: { VANTA_IPC_DIR: entry.env.VANTA_IPC_DIR, VANTA_MCP_TOKEN: entry.env.VANTA_MCP_TOKEN } } } };
}
