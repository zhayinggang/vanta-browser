import type {
  DesktopApi,
  Failure,
  ProcessReply,
  ProfilePreferences,
  ProfileProcess,
  ProfileProxy,
  ProfileRuntimeInput,
  Snapshot,
} from "../electron/contracts";
export type {
  LoginInput,
  ProfilePreferences,
  ProfileProcess,
  ProfileProxy,
  ProfileRuntimeInput,
  ProfileSummary,
  ProfileUserAgent,
  Snapshot,
  SyncState,
} from "../electron/contracts";

declare global {
  interface Window {
    vanta?: DesktopApi;
  }
}

const messages: Record<Failure, string> = {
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

export function subscribeOpenAccount(listener: () => void): () => void {
  if (!window.vanta?.onOpenAccount) return () => {};
  return window.vanta.onOpenAccount(listener);
}
