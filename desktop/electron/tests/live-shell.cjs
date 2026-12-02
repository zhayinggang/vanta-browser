// Run with node --test after building the daemon and the Electron application.
const assert = require("node:assert/strict");
const { once } = require("node:events");
const { join } = require("node:path");
const { randomUUID } = require("node:crypto");
const checkAvatar = process.env.VANTA_BROWSER_MODE === "custom" && process.env.VANTA_TEST_AVATAR === "1";
const avatarTimeout = 300000;

if (process.versions.electron) {
  const { app } = require("electron");
  const mark = step => require("node:fs").writeFileSync(join(process.env.VANTA_SHELL_TEST_ROOT, "stage"), step);
  mark("Electron main started");
  app.setPath("userData", process.env.VANTA_SHELL_TEST_ROOT);
  app.once("browser-window-created", (_event, win) => {
    mark("management window created");
    win.webContents.once("did-finish-load", async () => {
      try {
        mark("management page loaded");
        const id = JSON.stringify(randomUUID());
        const invoke = method => win.webContents.executeJavaScript("window.vanta." + method + "(" + id + ")");
        const accountEvent = (source, timeout = 12000) => win.webContents.executeJavaScript(`new Promise((resolve, reject) => {
          const unsubscribe = window.vanta.onOpenAccount(() => {
            clearTimeout(timer);
            unsubscribe();
            resolve(true);
          });
          const timer = setTimeout(() => {
            unsubscribe();
            reject(new Error("missing native openAccount event from " + ${JSON.stringify(source)}));
          }, ${timeout});
        })`);
        const custom = process.env.VANTA_BROWSER_MODE === "custom";
        mark("starting a fresh profile");
        const [, started] = await Promise.all([custom && accountEvent("first run"), invoke("startProfile").then(reply => {
          assert.equal(reply.ok, true, "startProfile: " + (reply.error || "no process"));
          assert.equal(reply.process.status, "running");
          mark("native window ready");
          return reply;
        })]);
        mark("browser window ready");
        assert.deepEqual((await invoke("profileStatus")).process, started.process);
        if (custom) {
          const {spawn} = require("node:child_process");
          const directory = join(process.env.VANTA_IPC_DIR, "local-profiles", started.process.profileId);
          async function navigate(url) {
            const open = spawn(process.env.VANTA_BROWSER_BIN, ["--user-data-dir=" + directory, url], {stdio: "ignore"});
            assert.equal((await once(open, "exit"))[0], 0, "test navigation failed");
          }
          for (const url of ["chrome://account/", "chrome://settings/people"]) {
            mark("opening " + url);
            await Promise.all([accountEvent(url), navigate(url)]);
          }
          if (checkAvatar) {
            mark("waiting for native toolbar avatar");
            const clicked = accountEvent("toolbar avatar", avatarTimeout);
            await navigate("about:blank");
            console.error("Click the native profile button in the Chromium window with a new blank tab.");
            await clicked;
          }
        }
        assert.equal((await invoke("stopProfile")).process.status, "stopped");
        mark("browser stopped");
        await require("node:fs/promises").writeFile(join(process.env.VANTA_SHELL_TEST_ROOT, "verified"), "ok");
        app.quit();
      } catch (error) {
        console.error(error.message);
        mark(error.message);
        app.exit(1);
      }
    });
  });
  require("../../dist-electron/main");
} else {
  const test = require("node:test");
  const { mkdtemp, readFile, rm } = require("node:fs/promises");
  const { spawn } = require("node:child_process");
  const { tmpdir } = require("node:os");
  const { setTimeout: delay } = require("node:timers/promises");
  const { callDaemon } = require("../../dist-electron/daemon");

  const deadlineMs = 75000 + (checkAvatar ? avatarTimeout : 0);
  test("Electron preload, main process and owned daemon launch a real browser", { timeout: deadlineMs }, async t => {
    assert.ok(process.env.VANTA_BROWSER_BIN, "set VANTA_BROWSER_BIN to the installed browser");
    const root = await mkdtemp(join(process.platform === "win32" ? tmpdir() : "/tmp", "vanta-shell-"));
    const ipc = join(root, "ipc");
    const child = spawn(require("electron"), [__filename], {
      env: { ...process.env, VANTA_SHELL_TEST_ROOT: root, VANTA_IPC_DIR: ipc,
        VANTA_BROWSER_MODE: process.env.VANTA_BROWSER_MODE || "stock" },
      stdio: ["ignore", "ignore", "inherit"],
    });
    const exited = once(child, "exit");
    // The shell, native account-event round trips and shutdown have independent deadlines.
    // The IPC-to-window startup bound is measured in live-browser.cjs.
    const timeout = setTimeout(() => child.kill("SIGKILL"), deadlineMs - 10000);
    t.after(async () => {
      clearTimeout(timeout);
      await rm(root, { recursive: true, force: true });
    });
    const [status, signal] = await exited;
    const stage = await readFile(join(root, "stage"), "utf8").catch(() => "before main entry");
    assert.equal(status, 0, "Electron exited at " + stage + " (" + (signal || status) + ")");
    assert.equal(await readFile(join(root, "verified"), "utf8"), "ok");
    if (process.env.VANTA_BROWSER_MODE === "custom") {
      t.diagnostic("onOpenAccount received from first run, chrome://account/, chrome://settings/people" +
        (checkAvatar ? " and the native toolbar avatar" : ""));
    }
    const deadline = Date.now() + 5000;
    while ((await callDaemon(ipc, { method: "state" })).ok) {
      assert.ok(Date.now() < deadline, "Electron-owned daemon survived normal application exit");
      await delay(30);
    }
  });
}
