import { contextBridge, ipcRenderer } from "electron";
import type { DesktopApi } from "./contracts";

const api: DesktopApi = {
  state: () => ipcRenderer.invoke("vanta:state"),
  login: input => ipcRenderer.invoke("vanta:login", input),
  requestOtp: target => ipcRenderer.invoke("vanta:requestOtp", target),
  logout: clear => ipcRenderer.invoke("vanta:logout", clear),
  syncNow: () => ipcRenderer.invoke("vanta:syncNow"),
};
contextBridge.exposeInMainWorld("vanta", api);
