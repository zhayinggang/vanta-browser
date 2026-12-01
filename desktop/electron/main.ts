import { app, BrowserWindow, ipcMain } from "electron";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { callDaemon } from "./daemon";
import { loginInput } from "./protocol";
import type { Reply, Request } from "./contracts";

const page = join(__dirname, "../dist/index.html");
let window: BrowserWindow | null = null;
app.setName("Vanta");
const commands: Record<Request["method"], (value: unknown) => Request | undefined> = {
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
    return callDaemon(join(app.getPath("userData"), "ipc"), request);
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
app.whenReady().then(() => {
  openWindow();
  app.on("activate", () => { if (!window) openWindow(); });
});
app.on("window-all-closed", () => { if (process.platform !== "darwin") app.quit(); });
