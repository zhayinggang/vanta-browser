import type {
  AuthState,
  DataReply,
  DesktopApi,
  Failure,
  ProcessReply,
  ProfileProcess,
  Snapshot,
  SyncStatusEvent,
} from "../electron/contracts";
export type {
  AuthState,
  AuthStatus,
  BookmarkNode,
  CloudFingerprint,
  CloudPlatform,
  CloudProfile,
  CloudProfileInput,
  DataReply,
  ExtensionAssignment,
  ExtensionAssignmentInput,
  ExtensionPackage,
  InitialBookmarkChoice,
  LoginInput,
  ProfilePreferences,
  ProfileProcess,
  ProfileProxy,
  ProfileRuntimeInput,
  ProfileSummary,
  ProfileTemplate as CloudProfileTemplate,
  ProfileTemplateInput,
  ProfileUserAgent,
  Snapshot,
  StagedExtension,
  SyncState,
  SyncStatusEvent,
} from "../electron/contracts";

declare global {
  interface Window {
    vanta?: DesktopApi;
  }
}

export const messages: Record<Failure, string> = {
  connection_failed: "无法连接服务器，请检查地址、网络和 HTTPS 证书。",
  stale_workspace: "服务器连接已切换，请重新载入界面。",
  server_required: "请先配置自建服务器地址。",
  unavailable: "本地守护进程或浏览器内核未就绪，请检查配置后重试。",
  unauthorized: "认证未通过，请重新登录。",
  invalid_argument: "配置参数无效（如时区名称、代理格式或 proxy_only 缺少代理），请检查后重试。",
  sync_failed: "书签同步失败，可以重新同步。",
};

export class SessionError extends Error {}

export async function invoke(
  call: (api: DesktopApi) => ReturnType<DesktopApi["state"]>
): Promise<Snapshot> {
  if (!window.vanta) throw Error(messages.unavailable);
  let reply;
  try {
    reply = await call(window.vanta);
  } catch {
    throw Error(messages.unavailable);
  }
  if (!reply.ok) {
    if (reply.error === "unauthorized") throw new SessionError(messages.unauthorized);
    throw Error(messages[reply.error]);
  }
  return reply.state;
}

export async function invokeProcess(
  call: (api: DesktopApi) => Promise<ProcessReply>
): Promise<{ state: Snapshot; process: ProfileProcess }> {
  if (!window.vanta) throw Error(messages.unavailable);
  let reply;
  try {
    reply = await call(window.vanta);
  } catch {
    throw Error(messages.unavailable);
  }
  if (!reply.ok) {
    if (reply.error === "unauthorized") throw new SessionError(messages.unauthorized);
    throw Error(messages[reply.error]);
  }
  return { state: reply.state, process: reply.process };
}

export async function invokeData<T>(
  call: (api: DesktopApi) => Promise<DataReply<T>>
): Promise<{ state: Snapshot; data: T }> {
  if (!window.vanta) throw Error(messages.unavailable);
  let reply;
  try {
    reply = await call(window.vanta);
  } catch {
    throw Error(messages.unavailable);
  }
  if (!reply.ok) {
    if (reply.error === "unauthorized") throw new SessionError(messages.unauthorized);
    throw Error(messages[reply.error]);
  }
  return { state: reply.state, data: reply.data };
}

export function subscribeOpenAccount(listener: () => void): () => void {
  if (!window.vanta?.onOpenAccount) return () => {};
  return window.vanta.onOpenAccount(listener);
}

export function subscribeAuthState(listener: (state: AuthState) => void): () => void {
  if (!window.vanta?.onAuthStateChanged) return () => {};
  return window.vanta.onAuthStateChanged(listener);
}

export function subscribeSyncStatus(listener: (event: SyncStatusEvent) => void): () => void {
  if (!window.vanta?.onSyncStatusChanged) return () => {};
  return window.vanta.onSyncStatusChanged(listener);
}
