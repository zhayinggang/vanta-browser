import { app, BrowserWindow, ipcMain } from "electron";
import { isAbsolute, join } from "node:path";
import { existsSync } from "node:fs";
import { spawn, type ChildProcess } from "node:child_process";
import { pathToFileURL } from "node:url";
import { callDaemon } from "./daemon";
import { loginInput, profileId, runtimeRequest } from "./protocol";
import type { Reply, Request } from "./contracts";

const page = join(__dirname, "../dist/index.html");
let window: BrowserWindow | null = null;
app.setName("Vanta");
const ipcDirectory = process.env.VANTA_IPC_DIR || join(app.getPath("userData"), "ipc");
let ownedDaemon: ChildProcess | undefined;
let daemonReady: Promise<void> | undefined;
function ensureDaemon() {
  return daemonReady ??= startDaemon();
}
async function startDaemon() {
  if (!isAbsolute(ipcDirectory) || (await callDaemon(ipcDirectory, { method: "state" })).ok) return;
  const name = process.platform === "win32" ? "vanta-daemon.exe" : "vanta-daemon";
  const binary = process.env.VANTA_DAEMON_BIN || (app.isPackaged
    ? join(process.resourcesPath, name)
    : ["debug", "release"].map(p => join(__dirname, "../daemon/target", p, name)).find(existsSync));
  if (!binary || !isAbsolute(binary) || !existsSync(binary)) return;
  const child = spawn(binary, ["--parent-stdio"], {
    env: { ...process.env, VANTA_IPC_DIR: ipcDirectory }, stdio: ["pipe", "ignore", "ignore"], windowsHide: true,
  });
  ownedDaemon = child;
  const finished = () => {
    if (ownedDaemon === child) {
      ownedDaemon = undefined;
      daemonReady = undefined;
    }
  };
  child.on("error", finished);
  child.stdin?.on("error", () => {});
  child.on("exit", finished);
  for (let i = 0; i < 60 && child.exitCode === null; i++) {
    if ((await callDaemon(ipcDirectory, { method: "state" })).ok) return;
    await new Promise(resolve => setTimeout(resolve, 50));
  }
}
function processRequest(method: "startProfile" | "stopProfile" | "profileStatus") {
  return (value: unknown): Request | undefined => {
    const id = profileId(value);
    if (id) return { method, profileId: id };
  };
}
const commands: Record<Request["method"], (value: unknown) => Request | undefined> = {
  startProfile: processRequest("startProfile"),
  stopProfile: processRequest("stopProfile"),
  profileStatus: processRequest("profileStatus"),
  setProfileRuntime: runtimeRequest,
  state: () => ({ method: "state" }),
  syncNow: () => ({ method: "syncNow" }),
  login: value => {
    const input = loginInput(value);
    if (input) return { method: "login", input };
  },
  requestOtp: value => typeof value === "string" && value.length > 0 && value.length <= 320
    ? { method: "requestOtp", target: value } : undefined,
  logout: value => typeof value === "boolean" ? { method: "logout", clearLocalData: value } : undefined,
};
for (const [method, parse] of Object.entries(commands)) {
  ipcMain.handle("vanta:" + method, async (event, value: unknown): Promise<Reply> => {
    const frame = event.senderFrame;
    if (!window || frame !== window.webContents.mainFrame || frame?.url !== pathToFileURL(page).href)
      return { ok: false, error: "unauthorized" };
    const request = parse(value);
    if (!request) return { ok: false, error: "invalid_argument" };
    await ensureDaemon();
    const reply = await callDaemon(ipcDirectory, request);
    if (!reply.ok && reply.error === "unavailable" && !ownedDaemon) daemonReady = undefined;
    return reply;
  });
}

function openWindow() {
  window = new BrowserWindow({
    width: 1040, height: 720, minWidth: 360, minHeight: 440,
    webPreferences: { preload: join(__dirname, "preload.js"), sandbox: true, contextIsolation: true, nodeIntegration: false },
  });
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", event => event.preventDefault());
  window.on("closed", () => { window = null; });
  void window.loadFile(page);
}
let closing = false;
async function pollAccount() {
  await ensureDaemon();
  while (!closing) {
    const reply = await callDaemon(ipcDirectory, { method: "pollAccount" });
    if (reply.ok && reply.openAccount && !closing) {
      if (!window) openWindow();
      if (window?.isMinimized()) window.restore();
      window?.show();
      window?.focus();
      const target = window?.webContents;
      const notify = () => { if (target && !target.isDestroyed()) target.send("vanta:openAccount"); };
      if (target?.isLoadingMainFrame()) target.once("did-finish-load", notify);
      else notify();
    }
    await new Promise(resolve => setTimeout(resolve, 750));
  }
}
app.whenReady().then(() => {
  void ensureDaemon();
  openWindow();
  void pollAccount();
  app.on("activate", () => { if (!window) openWindow(); });
});
app.on("before-quit", () => { closing = true; ownedDaemon?.stdin?.end(); });
app.on("window-all-closed", () => { if (process.platform !== "darwin") app.quit(); });
