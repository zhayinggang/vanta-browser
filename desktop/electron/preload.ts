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

const api: DesktopApi = {
  state: () => ipcRenderer.invoke("vanta:state"),
  login: input => ipcRenderer.invoke("vanta:login", input),
  requestOtp: target => ipcRenderer.invoke("vanta:requestOtp", target),
  logout: clear => ipcRenderer.invoke("vanta:logout", clear),
  syncNow: id => id === undefined ? ipcRenderer.invoke("vanta:syncNow") : ipcRenderer.invoke("vanta:syncNow", id),
  startProfile: id => ipcRenderer.invoke("vanta:startProfile", id),
  stopProfile: id => ipcRenderer.invoke("vanta:stopProfile", id),
  profileStatus: id => ipcRenderer.invoke("vanta:profileStatus", id),
  setProfileRuntime: (profileId, input) => ipcRenderer.invoke("vanta:setProfileRuntime", { profileId, input }),
  listProfiles: () => ipcRenderer.invoke("vanta:listProfiles"),
  getProfile: id => ipcRenderer.invoke("vanta:getProfile", id),
  saveProfile: input => ipcRenderer.invoke("vanta:saveProfile", input),
  deleteProfile: id => ipcRenderer.invoke("vanta:deleteProfile", id),
  listProfileTemplates: () => ipcRenderer.invoke("vanta:listProfileTemplates"),
  saveProfileTemplate: input => ipcRenderer.invoke("vanta:saveProfileTemplate", input),
  generateProfile: (platform, templateId) => ipcRenderer.invoke("vanta:generateProfile", { platform, templateId }),
  getBookmarkTree: profileId => ipcRenderer.invoke("vanta:getBookmarkTree", profileId),
  resolveInitialBookmarks: (choice, profileId) => ipcRenderer.invoke("vanta:resolveInitialBookmarks", { choice, profileId }),
  listExtensionPackages: () => ipcRenderer.invoke("vanta:listExtensionPackages"),
  listExtensions: profileId => ipcRenderer.invoke("vanta:listExtensions", profileId),
  uploadExtension: () => ipcRenderer.invoke("vanta:uploadExtension"),
  favoriteExtension: crxId => ipcRenderer.invoke("vanta:favoriteExtension", crxId),
  saveExtensionAssignment: input => ipcRenderer.invoke("vanta:saveExtensionAssignment", input),
  deleteExtensionAssignment: id => ipcRenderer.invoke("vanta:deleteExtensionAssignment", id),
  stageProfileExtension: (profileId, assignmentId) => ipcRenderer.invoke("vanta:stageProfileExtension", { profileId, assignmentId }),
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
