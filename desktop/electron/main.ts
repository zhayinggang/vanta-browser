import { app, BrowserWindow, dialog, ipcMain, type WebFrameMain } from "electron";
import { extname, isAbsolute, join } from "node:path";
import { existsSync } from "node:fs";
import { spawn, type ChildProcess } from "node:child_process";
import { pathToFileURL } from "node:url";
import { callDaemon, exportDiagnostics } from "./daemon";
import { cloudRequest, loginInput, profileId, runtimeRequest, settingsRequest } from "./protocol";
import type { AuthState, Reply, Request, Snapshot, SyncStatusEvent } from "./contracts";

const page = join(__dirname, "../dist/index.html");
const pageUrl = pathToFileURL(page).href;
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
const commands: Partial<Record<Request["method"], (value: unknown) => Request | undefined>> = {
  startProfile: processRequest("startProfile"),
  stopProfile: processRequest("stopProfile"),
  profileStatus: processRequest("profileStatus"),
  setProfileRuntime: runtimeRequest,
  state: () => ({ method: "state" }),
  login: value => {
    const input = loginInput(value);
    if (input) return { method: "login", input };
  },
  requestOtp: value => typeof value === "string" && value.length > 0 && value.length <= 320
    ? { method: "requestOtp", target: value } : undefined,
  logout: value => typeof value === "boolean" ? { method: "logout", clearLocalData: value } : undefined,
};
const cloudMethods = [
  "syncNow", "listProfiles", "getProfile", "saveProfile", "deleteProfile", "listProfileTemplates", "saveProfileTemplate",
  "generateProfile", "getBookmarkTree", "resolveInitialBookmarks", "listExtensionPackages", "listExtensions",
  "favoriteExtension", "saveExtensionAssignment", "deleteExtensionAssignment", "stageProfileExtension",
] as const satisfies Request["method"][];
for (const method of ["getDesktopSettings", "testServer", "setServer", "setMcpAccess"] as const)
  commands[method] = value => settingsRequest(method, value);
for (const method of cloudMethods) commands[method] = value => cloudRequest(method, value);

let authEpoch = 0;
let authPending = 0;
let authQueue = Promise.resolve();
let publishedAuth: AuthState | undefined;
let documentWorkspace: string | undefined;
const publishedSync = new Map<string, string>();

function trustedFrame(frame: WebFrameMain | null | undefined): frame is WebFrameMain {
  return !!window && !window.webContents.isDestroyed() && frame === window.webContents.mainFrame && frame?.url === pageUrl;
}

function publishStatus(state: Snapshot, events: SyncStatusEvent[] = []) {
  const frame = window?.webContents.mainFrame;
  if (!trustedFrame(frame) || window?.webContents.isLoadingMainFrame()) return;
  const auth: AuthState = { account: state.account, authStatus: state.authStatus ?? (state.account ? "active" : "signed_out") };
  if (publishedAuth?.account !== auth.account || publishedAuth?.authStatus !== auth.authStatus) {
    publishedAuth = auth;
    publishedSync.clear();
    frame.send("vanta:authStateChanged", auth);
  }
  if (auth.authStatus !== "active") return;
  for (const event of events) {
    const serial = JSON.stringify(event);
    if (publishedSync.get(event.scopeId) === serial) continue;
    publishedSync.set(event.scopeId, serial);
    frame.send("vanta:syncStatusChanged", event);
  }
}

async function dispatch(request: Parameters<typeof callDaemon>[1], workspace?: string) {
  await ensureDaemon();
  const reply = await callDaemon(ipcDirectory, request, workspace);
  if (!reply.ok && reply.error === "unavailable" && !ownedDaemon) daemonReady = undefined;
  return reply;
}

function dispatchAuth(request: Request, frame: WebFrameMain, workspace?: string) {
  const epoch = ++authEpoch;
  authPending++;
  const run = authQueue.then(async (): Promise<Reply> => {
    if (!trustedFrame(frame)) return { ok: false, error: "unauthorized" };
    const reply = await dispatch(request, workspace);
    if (epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
    if (reply.ok && request.method === "setServer" && reply.settings?.workspace !== workspace) {
      // Only the main process can navigate the trusted window. A fresh document binds to the new source.
      documentWorkspace = undefined;
      void window?.loadFile(page);
    } else if (reply.ok) publishStatus(reply.state);
    return reply;
  }).finally(() => { authPending--; });
  authQueue = run.then(() => {}, () => {});
  return run;
}

for (const [method, parse] of Object.entries(commands)) {
  ipcMain.handle("vanta:" + method, async (event, value: unknown, workspace?: string) => {
    const frame = event.senderFrame;
    if (!trustedFrame(frame)) return { ok: false, error: "unauthorized" };
    const request = parse(value);
    if (!request) return { ok: false, error: "invalid_argument" };
    if (request.method === "login" || request.method === "logout" || request.method === "setServer") return dispatchAuth(request, frame, workspace);
    const epoch = authEpoch;
    await authQueue;
    if (epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
    const reply = await dispatch(request, workspace);
    if (epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
    if (request.method === "getDesktopSettings" && reply.ok && reply.settings)
      documentWorkspace = reply.settings.workspace;
    return reply;
  });
}

ipcMain.handle("vanta:exportDiagnostics", async (event, value: unknown, workspace?: string) => {
  const frame = event.senderFrame;
  if (!trustedFrame(frame)) return { ok: false, error: "unauthorized" };
  if (value !== undefined) return { ok: false, error: "invalid_argument" };
  const epoch = authEpoch;
  await authQueue;
  if (epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
  await ensureDaemon();
  if (epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
  const reply = await exportDiagnostics(ipcDirectory, workspace);
  if (!reply.ok && reply.error === "unavailable" && !ownedDaemon) daemonReady = undefined;
  return epoch === authEpoch && trustedFrame(frame) ? reply : { ok: false, error: "unauthorized" };
});

ipcMain.handle("vanta:uploadExtension", async (event, value: unknown, workspace?: string) => {
  const frame = event.senderFrame;
  const owner = window;
  if (!owner || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
  if (value !== undefined) return { ok: false, error: "invalid_argument" };
  const epoch = authEpoch;
  await authQueue;
  const before = await dispatch({ method: "state" }, workspace);
  if (!before.ok) return before;
  if (!before.state.account || epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
  const selected = await dialog.showOpenDialog(owner, { properties: ["openFile"], filters: [{ name: "Chrome extension", extensions: ["crx"] }] })
    .catch(() => undefined);
  if (!selected) return { ok: false, error: "unavailable" };
  const path = selected.filePaths[0];
  if (selected.canceled || selected.filePaths.length !== 1 || !isAbsolute(path) || extname(path).toLowerCase() !== ".crx")
    return { ok: false, error: "invalid_argument" };
  if (epoch !== authEpoch || !trustedFrame(frame)) return { ok: false, error: "unauthorized" };
  const after = await dispatch({ method: "state" }, workspace);
  if (!after.ok) return after;
  if (after.state.account !== before.state.account || epoch !== authEpoch || !trustedFrame(frame))
    return { ok: false, error: "unauthorized" };
  const uploaded = await dispatch({ method: "uploadExtension", path, expectedAccount: before.state.account }, workspace);
  return epoch === authEpoch && trustedFrame(frame) ? uploaded : { ok: false, error: "unauthorized" };
});

function openWindow() {
  const iconPath = join(__dirname, "../assets/vexel-console.png");
  window = new BrowserWindow({
    width: 1040, height: 720, minWidth: 360, minHeight: 440,
    ...(existsSync(iconPath) ? { icon: iconPath } : {}),
    webPreferences: { preload: join(__dirname, "preload.js"), sandbox: true, contextIsolation: true, nodeIntegration: false },
  });
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", event => event.preventDefault());
  window.webContents.on("did-start-loading", () => { documentWorkspace = undefined; publishedAuth = undefined; publishedSync.clear(); });
  window.on("closed", () => { window = null; });
  void window.loadFile(page);
}
let closing = false;
async function pollAccount() {
  await ensureDaemon();
  while (!closing) {
    const epoch = authEpoch;
    const canPublish = authPending === 0;
    const bound = documentWorkspace;
    const reply = await dispatch({ method: "pollAccount" }, bound);
    if (!reply.ok && reply.error === "stale_workspace" && bound === documentWorkspace && !closing &&
        authPending === 0 && !window?.webContents.isLoadingMainFrame()) void window?.loadFile(page);
    if (reply.ok && bound === documentWorkspace && !closing && canPublish && epoch === authEpoch && authPending === 0) publishStatus(reply.state, reply.syncEvents);
    if (reply.ok && reply.openAccount && !closing) {
      if (!window) openWindow();
      if (window?.isMinimized()) window.restore();
      window?.show();
      window?.focus();
      const target = window?.webContents;
      const notify = () => {
        if (!target || target.isDestroyed()) return;
        const frame = target.mainFrame;
        if (trustedFrame(frame)) frame.send("vanta:openAccount");
      };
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
