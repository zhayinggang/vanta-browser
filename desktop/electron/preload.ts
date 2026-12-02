import { contextBridge, ipcRenderer } from "electron";
import type { DesktopApi } from "./contracts";

const accountListeners = new Set<() => void>();
let pendingAccount = false;
function notifyAccount() {
  pendingAccount = accountListeners.size === 0;
  for (const listener of accountListeners) listener();
}
ipcRenderer.on("vanta:openAccount", notifyAccount);

const api: DesktopApi = {
  state: () => ipcRenderer.invoke("vanta:state"),
  login: input => ipcRenderer.invoke("vanta:login", input),
  requestOtp: target => ipcRenderer.invoke("vanta:requestOtp", target),
  logout: clear => ipcRenderer.invoke("vanta:logout", clear),
  syncNow: () => ipcRenderer.invoke("vanta:syncNow"),
  startProfile: id => ipcRenderer.invoke("vanta:startProfile", id),
  stopProfile: id => ipcRenderer.invoke("vanta:stopProfile", id),
  profileStatus: id => ipcRenderer.invoke("vanta:profileStatus", id),
  setProfileRuntime: (profileId, input) => ipcRenderer.invoke("vanta:setProfileRuntime", { profileId, input }),
  onOpenAccount: listener => {
    if (typeof listener !== "function") throw new TypeError("Expected an account listener");
    const notify = () => listener();
    accountListeners.add(notify);
    if (pendingAccount) queueMicrotask(() => { if (pendingAccount) notifyAccount(); });
    return () => { accountListeners.delete(notify); };
  },
};
contextBridge.exposeInMainWorld("vanta", api);
