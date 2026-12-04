import { contextBridge, ipcRenderer } from "electron";
import type { AuthState, DesktopApi, SyncStatusEvent } from "./contracts";

const accountListeners = new Set<() => void>();
let pendingAccount = false;
function notifyAccount() {
  pendingAccount = accountListeners.size === 0;
  for (const listener of accountListeners) listener();
}
ipcRenderer.on("vanta:openAccount", notifyAccount);

const authListeners = new Set<(state: AuthState) => void>();
const syncListeners = new Set<(state: SyncStatusEvent) => void>();
const syncScopes = new Map<string, SyncStatusEvent>();
let auth: AuthState | undefined;

ipcRenderer.on("vanta:authStateChanged", (_event, next: AuthState) => {
  if (auth?.account !== next.account || next.authStatus !== "active") syncScopes.clear();
  auth = next;
  for (const listener of authListeners) listener(next);
});
ipcRenderer.on("vanta:syncStatusChanged", (_event, next: SyncStatusEvent) => {
  if (auth?.authStatus !== "active") return;
  syncScopes.set(next.scopeId, next);
  for (const listener of syncListeners) listener(next);
});

function subscribe<T>(listeners: Set<(state: T) => void>, listener: (state: T) => void, replay: (notify: (state: T) => void) => void) {
  if (typeof listener !== "function") throw new TypeError("Expected a status listener");
  const notify = (value: T) => listener(value);
  listeners.add(notify);
  queueMicrotask(() => { if (listeners.has(notify)) replay(notify); });
  return () => { listeners.delete(notify); };
}

// A document keeps the workspace it booted in, including during a concurrent switch.
let workspace: string | undefined;
function invoke(channel: string, ...args: unknown[]) {
  return workspace ? ipcRenderer.invoke(channel, args[0], workspace) : ipcRenderer.invoke(channel, ...args);
}

const api: DesktopApi = {
  exportDiagnostics: () => invoke("vanta:exportDiagnostics"),
  getDesktopSettings: async () => {
    const reply = await invoke("vanta:getDesktopSettings");
    if (reply.ok) workspace ??= reply.settings.workspace;
    return reply;
  },
  testServer: origin => invoke("vanta:testServer", origin),
  setServer: origin => invoke("vanta:setServer", origin),
  setMcpAccess: selection => invoke("vanta:setMcpAccess", selection),
  state: () => invoke("vanta:state"),
  login: input => invoke("vanta:login", input),
  requestOtp: target => invoke("vanta:requestOtp", target),
  logout: clear => invoke("vanta:logout", clear),
  syncNow: id => id === undefined ? invoke("vanta:syncNow") : invoke("vanta:syncNow", id),
  startProfile: id => invoke("vanta:startProfile", id),
  stopProfile: id => invoke("vanta:stopProfile", id),
  profileStatus: id => invoke("vanta:profileStatus", id),
  setProfileRuntime: (profileId, input) => invoke("vanta:setProfileRuntime", { profileId, input }),
  listProfiles: () => invoke("vanta:listProfiles"),
  getProfile: id => invoke("vanta:getProfile", id),
  saveProfile: input => invoke("vanta:saveProfile", input),
  deleteProfile: id => invoke("vanta:deleteProfile", id),
  listProfileTemplates: () => invoke("vanta:listProfileTemplates"),
  saveProfileTemplate: input => invoke("vanta:saveProfileTemplate", input),
  generateProfile: (platform, templateId) => invoke("vanta:generateProfile", { platform, templateId }),
  getBookmarkTree: profileId => invoke("vanta:getBookmarkTree", profileId),
  resolveInitialBookmarks: (choice, profileId) => invoke("vanta:resolveInitialBookmarks", { choice, profileId }),
  listExtensionPackages: () => invoke("vanta:listExtensionPackages"),
  listExtensions: profileId => invoke("vanta:listExtensions", profileId),
  uploadExtension: () => invoke("vanta:uploadExtension"),
  favoriteExtension: crxId => invoke("vanta:favoriteExtension", crxId),
  saveExtensionAssignment: input => invoke("vanta:saveExtensionAssignment", input),
  deleteExtensionAssignment: id => invoke("vanta:deleteExtensionAssignment", id),
  stageProfileExtension: (profileId, assignmentId) => invoke("vanta:stageProfileExtension", { profileId, assignmentId }),
  onAuthStateChanged: listener => {
    const initial = auth;
    return subscribe(authListeners, listener, notify => { if (initial && initial === auth) notify(initial); });
  },
  onSyncStatusChanged: listener => {
    const initial = [...syncScopes.values()];
    return subscribe(syncListeners, listener, notify => {
      for (const event of initial) if (syncScopes.get(event.scopeId) === event) notify(event);
    });
  },
  onOpenAccount: listener => {
    if (typeof listener !== "function") throw new TypeError("Expected an account listener");
    const notify = () => listener();
    accountListeners.add(notify);
    if (pendingAccount) queueMicrotask(() => { if (pendingAccount) notifyAccount(); });
    return () => { accountListeners.delete(notify); };
  },
};
contextBridge.exposeInMainWorld("vanta", api);
