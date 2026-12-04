const test = require("node:test");
const assert = require("node:assert/strict");
const { profileId, cloudRequest, decodeDiagnosticsReply, decodeReply, runtimeRequest } = require("../../dist-electron/protocol");
const { decodeDaemonReply } = require("../../dist-electron/daemon");
const { randomUUID } = require("node:crypto");
const id = randomUUID();
const state = { account: null, profiles: [], sync: null };
const activeState = { account: randomUUID(), profiles: [], sync: null, authStatus: "active" };
const crxId = "ab".repeat(16);
const sha256 = "ef".repeat(32);
const diagnostics = { pathSummary: `diagnostics/vanta-diagnostics-${id.replaceAll("-", "")}.zip`,
  includedReports: 2, filteredReports: 1 };

test("process commands accept a canonical local profile identifier", () => {
  assert.equal(profileId(id.toUpperCase()), id);
  for (const value of ["../x", "00000000-0000-0000-0000-000000000000", {profileId:id, binary:"other"}])
    assert.equal(profileId(value), undefined);
});
test("start and stop results are bound to the request and project only public fields", () => {
  const running = { profileId:id, status:"running", pid:7, generation:randomUUID(), readyMs:280 };
  const stopped = { profileId:id, status:"stopped", pid:null, generation:null, readyMs:null };
  for (const process of [running,stopped]) {
    const reply = { ok:true, state, process:{...process,proxy:"private",accessToken:"private"} };
    assert.deepEqual(decodeReply(reply,id),{ok:true,state,process});
    assert.throws(()=>decodeReply(reply,randomUUID()));
  }
  assert.throws(()=>decodeReply({ok:true,state,process:{...running,pid:0}},id));
  assert.throws(()=>decodeReply({ok:true,state},id));
  assert.deepEqual(decodeReply({ok:false,error:"unavailable"},id),{ok:false,error:"unavailable"});
});

test("runtime input permits only bounded profile preferences and proxy fields", () => {
  const fingerprint = { schema_version: 1, languages: ["fr-CA", "en"], timezone: "America/Toronto", webrtc_policy: "proxy_only" };
  const proxy = { scheme: "http", host: "127.0.0.1", port: 8080, username: "fixture", password: "fixture" };
  const input = { fingerprint, proxy };
  assert.deepEqual(runtimeRequest({ profileId: id, input }), { method: "setProfileRuntime", profileId: id, input });
  assert.deepEqual(runtimeRequest({ profileId: id, input: {} }).input, { fingerprint: null, proxy: null });
  assert.equal(runtimeRequest({
    profileId: id, input: { fingerprint: { schema_version: 1, webrtc_policy: "disabled" } },
  }).input.fingerprint.webrtc_policy, "disabled");
  const user_agent = { platform: "macOS", chromium_major: 159, product_version: "1.2.0" };
  assert.deepEqual(runtimeRequest({
    profileId: id, input: { ...input, fingerprint: { ...fingerprint, user_agent } },
  }).input.fingerprint.user_agent, user_agent);
  assert.deepEqual(runtimeRequest({
    profileId: id, input: { fingerprint: { schema_version: 1, font_families: [] } },
  }).input.fingerprint.font_families, []);
  assert.deepEqual(decodeReply({ ok: true, state, ...input, accessToken: "fixture" }), { ok: true, state });
  for (const invalid of [
    { ...input, accessToken: "fixture" },
    { fingerprint },
    { ...input, fingerprint: { ...fingerprint, schema_version: 2 } },
    { ...input, fingerprint: { ...fingerprint, languages: ["en-US\r\nother: injected"] } },
    { ...input, fingerprint: { ...fingerprint, timezone: "../etc/localtime" } },
    { ...input, proxy: { ...proxy, scheme: "socks5" } },
    { ...input, proxy: { ...proxy, port: 70000 } },
    { ...input, fingerprint: { ...fingerprint, user_agent: { ...user_agent, platform: "Android" } } },
    { ...input, fingerprint: { ...fingerprint, user_agent: { ...user_agent, product_version: "1\n2" } } },
    { ...input, fingerprint: { ...fingerprint, font_families: ["Menlo\nMonaco"] } },
  ]) {
    assert.equal(runtimeRequest({ profileId: id, input: invalid }), undefined);
  }
});

test("preload delivers early account requests and removes unsubscribed listeners", async () => {
  const { EventEmitter } = require("node:events");
  const { readFileSync } = require("node:fs");
  const { runInNewContext } = require("node:vm");
  const ipcRenderer = new EventEmitter();
  ipcRenderer.invoke = async (...args) => args;
  let api;
  const contextBridge = { exposeInMainWorld(_name, value) { api = value; } };
  runInNewContext(readFileSync(require.resolve("../../dist-electron/preload"), "utf8"), {
    exports: {}, queueMicrotask, require: () => ({ ipcRenderer, contextBridge }),
  });
  ipcRenderer.emit("vanta:openAccount");
  let received = 0;
  const unsubscribe = api.onOpenAccount(() => { received++; });
  await Promise.resolve();
  assert.equal(received, 1);
  ipcRenderer.emit("vanta:openAccount");
  assert.equal(received, 2);
  unsubscribe();
  ipcRenderer.emit("vanta:openAccount");
  assert.equal(received, 2);
  const input = { fingerprint: { schema_version: 1, languages: ["en-US"] } };
  const [channel, args] = await api.setProfileRuntime(id, input);
  assert.equal(channel, "vanta:setProfileRuntime");
  assert.equal(args.profileId, id);
  assert.deepEqual(args.input, input);
});

test("cloud commands allow canonical bounded domain inputs only", () => {
  const fingerprint = { schema_version: 1, platform: "macos", user_agent: "fixture-agent",
    screen: { width: 1920, height: 1080, device_pixel_ratio: 2 },
    client_hints: { brands: [{ brand: "Chrome", version: "159" }] }, location: { latitude: 60, longitude: -31 } };
  const input = { id, name: "Work", bookmarkMode: "profile_isolated", fingerprint, proxy: null };
  assert.deepEqual(cloudRequest("saveProfile", input), { method: "saveProfile", input });
  assert.equal(cloudRequest("saveProfile", { ...input, account: activeState.account }), undefined);
  assert.equal(cloudRequest("saveProfile", { ...input, proxy: undefined }), undefined);
  assert.equal(cloudRequest("saveProfile", { ...input, fingerprint: { ...fingerprint, screen: { ...fingerprint.screen, password: "fixture" } } }), undefined);
  assert.deepEqual(cloudRequest("generateProfile", { platform: "windows", templateId: id }), { method: "generateProfile", platform: "windows", templateId: id });
  assert.deepEqual(cloudRequest("syncNow", undefined), { method: "syncNow" });
  assert.deepEqual(cloudRequest("resolveInitialBookmarks", { profileId: id, choice: "overwrite" }), { method: "resolveInitialBookmarks", profileId: id, choice: "overwrite" });
  assert.equal(cloudRequest("resolveInitialBookmarks", { profileId: id, choice: "erase" }), undefined);
  assert.equal(cloudRequest("uploadExtension", { path: "/tmp/private.crx" }), undefined);
  assert.equal(cloudRequest("stageProfileExtension", { profileId: id, assignmentId: id, path: "/tmp/private.crx" }), undefined);

  const global = { crxId, version: "1.2.3", scope: "global", targetProfileId: null, enabled: false, autoUpdate: false };
  assert.deepEqual(cloudRequest("saveExtensionAssignment", global), { method: "saveExtensionAssignment", input: global });
  assert.deepEqual(cloudRequest("saveExtensionAssignment", { ...global, scope: "profile", targetProfileId: id.toUpperCase() }).input,
    { ...global, scope: "profile", targetProfileId: id });
  assert.equal(cloudRequest("saveExtensionAssignment", { ...global, targetProfileId: id }), undefined);
  assert.equal(cloudRequest("saveExtensionAssignment", { ...global, version: "1.65536" }), undefined);
  assert.equal(cloudRequest("saveExtensionAssignment", { ...global, autoUpdate: undefined }), undefined);
});

test("cloud reply projections drop proxy credentials, tokens, raw paths and signed URLs", () => {
  const secret = "fixture-secret";
  const fingerprint = { schema_version: 1, graphics: { webgl_vendor: "fixture" }, client_hints: { brands: [{ brand: "fixture", version: "2" }] } };
  const data = { id, name: "Work", bookmarkMode: "profile_isolated", fingerprint, hasProxy: true };
  const reply = { ok: true, state: { ...activeState, refreshToken: secret }, accessToken: secret, data: {
    ...data, proxy: { password: secret }, fingerprint: { ...fingerprint, token: secret,
      graphics: { ...fingerprint.graphics, secret }, client_hints: { brands: [{ ...fingerprint.client_hints.brands[0], secret }] } },
  } };
  assert.deepEqual(decodeDaemonReply(reply, { method: "getProfile", profileId: id }), { ok: true, state: activeState, data });
  assert.deepEqual(decodeDaemonReply(reply, { method: "saveProfile", input: { id } }).data,
    { id, name: "Work", bookmarkMode: "profile_isolated" });
  assert.throws(() => decodeDaemonReply(reply, { method: "getProfile", profileId: randomUUID() }));
  assert.throws(() => decodeDaemonReply({ ...reply, state }, { method: "getProfile", profileId: id }));
  const staged = { kind: "crx", extensionId: crxId, version: "1.2.3", sha256 };
  assert.deepEqual(decodeDaemonReply({ ...reply, data: { ...staged, path: secret, downloadUrl: secret } }, {
    method: "stageProfileExtension", profileId: id, assignmentId: id,
  }), { ok: true, state: activeState, data: staged });
  const assignment = { id, crxId, version: "1.2.3", sha256, scope: "profile", targetProfileId: id, enabled: true, autoUpdate: false };
  assert.deepEqual(decodeDaemonReply({ ...reply, data: [{ ...assignment, download: { downloadUrl: secret } }] }, {
    method: "listExtensions", profileId: id,
  }).data, [assignment]);
  const bookmark = { id, parentId: null, rootKind: "bookmark_bar", nodeType: "folder", title: "", url: null, rankKey: "F000000000000000" };
  assert.deepEqual(decodeDaemonReply({ ...reply, data: [{ ...bookmark, secret }] }, { method: "getBookmarkTree" }).data, [bookmark]);
  assert.throws(() => decodeDaemonReply({ ...reply, data: undefined }, { method: "getBookmarkTree" }));
});

test("diagnostics exposes only a generated relative ZIP location and bounded report counts", () => {
  const reply = { ok: true, state: activeState, diagnostics: { ...diagnostics,
    source: "/path/to/private/Crashpad", dump: "opaque", token: "fixture-secret" } };
  assert.deepEqual(decodeDiagnosticsReply(reply), { ok: true, diagnostics });
  for (const pathSummary of ["/tmp/private.zip", "..\\private.zip", "diagnostics/../private.zip",
    "diagnostics/vanta-diagnostics-private.zip", diagnostics.pathSummary + "\n"])
    assert.throws(() => decodeDiagnosticsReply({ ...reply, diagnostics: { ...diagnostics, pathSummary } }));
  for (const filteredReports of [undefined, -1, 1.5, "1", 999, 1001])
    assert.throws(() => decodeDiagnosticsReply({ ...reply, diagnostics: { ...diagnostics, filteredReports } }));
  assert.deepEqual(decodeDiagnosticsReply({ ok: false, error: "stale_workspace", details: "fixture-secret" }),
    { ok: false, error: "stale_workspace" });
});

test("poll projects sync status only for authenticated accounts, retaining revision and initial choice", () => {
  const sync = { phase: "offline_pending", pending: 2, lastSuccessMs: null, awaitingInitialChoice: true };
  const event = { scopeId: "00000000-0000-0000-0000-000000000000", state: sync, revision: 3, awaitingInitialChoice: true };
  const raw = { ok: true, openAccount: true, state: { ...activeState, sync }, syncEvents: [{ ...event, token: "fixture", state: { ...sync, url: "fixture" } }] };
  const got = decodeDaemonReply(raw, { method: "pollAccount" });
  assert.deepEqual(got.syncEvents, [event]);
  assert.equal(got.openAccount, true);
  assert.deepEqual(got.state.sync, sync);
  assert.deepEqual(decodeDaemonReply({ ...raw, state: { ...state, authStatus: "revoked" } }, { method: "pollAccount" }).syncEvents, []);
  assert.throws(() => decodeDaemonReply({ ...raw, state: { ...state, authStatus: "active" } }, { method: "pollAccount" }));
});

test("preload exposes cloud calls and clears previous-account sync events on revocation", async () => {
  const { EventEmitter } = require("node:events");
  const { readFileSync } = require("node:fs");
  const { runInNewContext } = require("node:vm");
  const ipcRenderer = new EventEmitter();
  ipcRenderer.invoke = async (...args) => args;
  let api;
  const contextBridge = { exposeInMainWorld(_name, value) { api = value; } };
  runInNewContext(readFileSync(require.resolve("../../dist-electron/preload"), "utf8"), {
    exports: {}, queueMicrotask, require: () => ({ ipcRenderer, contextBridge }),
  });
  assert.deepEqual(await api.uploadExtension("/tmp/injected.crx"), ["vanta:uploadExtension"]);
  assert.deepEqual(await api.getBookmarkTree(id), ["vanta:getBookmarkTree", id]);
  const [method, selection] = await api.resolveInitialBookmarks("merge", id);
  assert.equal(method, "vanta:resolveInitialBookmarks");
  assert.deepEqual({ ...selection }, { choice: "merge", profileId: id });
  assert.deepEqual(await api.exportDiagnostics("/tmp/injected.zip"), ["vanta:exportDiagnostics"]);
  ipcRenderer.invoke = async (...args) => args[0] === "vanta:getDesktopSettings"
    ? { ok: true, settings: { workspace: id } } : args;
  await api.getDesktopSettings();
  assert.deepEqual(await api.exportDiagnostics(), ["vanta:exportDiagnostics", undefined, id]);
  const sync = { scopeId: id, state: { phase: "synced", pending: 0, lastSuccessMs: 1 }, revision: 1 };
  const auth = { account: activeState.account, authStatus: "active" };
  const revoked = { account: null, authStatus: "revoked" };
  ipcRenderer.emit("vanta:authStateChanged", { native: true }, auth);
  ipcRenderer.emit("vanta:syncStatusChanged", { native: true }, sync);
  const events = [];
  const unsubscribe = api.onSyncStatusChanged((...args) => events.push(args));
  await Promise.resolve();
  assert.deepEqual(events, [[sync]]);
  unsubscribe();
  ipcRenderer.emit("vanta:authStateChanged", { native: true }, revoked);
  ipcRenderer.emit("vanta:syncStatusChanged", { native: true }, sync);
  api.onSyncStatusChanged((...args) => events.push(args));
  const statuses = [];
  api.onAuthStateChanged((...args) => statuses.push(args));
  await Promise.resolve();
  assert.deepEqual(events, [[sync]]);
  assert.deepEqual(statuses, [[revoked]]);
});

test("main requires the trusted top frame and binds extension and diagnostics operations to the account epoch", async () => {
  const { EventEmitter } = require("node:events");
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const { pathToFileURL } = require("node:url");
  const { runInNewContext } = require("node:vm");
  const main = require.resolve("../../dist-electron/main");
  const commands = new Map();
  const calls = [];
  let active = activeState;
  let pick;
  let win;
  let holdTree;
  let holdDiagnostics;
  class BrowserWindow extends EventEmitter {
    constructor() {
      super();
      win = this;
      this.webContents = new EventEmitter();
      Object.assign(this.webContents, {
        setWindowOpenHandler() {}, isDestroyed: () => false, isLoadingMainFrame: () => false,
        mainFrame: { send() {} },
      });
    }
    loadFile(page) { this.webContents.mainFrame.url = pathToFileURL(page).href; }
  }
  const app = new EventEmitter();
  Object.assign(app, { setName() {}, getPath: () => "/tmp", whenReady: () => new Promise(() => {}) });
  const callsTo = method => calls.filter(call => call.method === method);
  const callDaemon = async (_directory, request) => {
    calls.push({ ...request });
    if (request.method === "logout") active = state;
    const response = { ok: true, state: active };
    if (request.method === "getBookmarkTree" && holdTree) await holdTree();
    return response;
  };
  const exportDiagnostics = async (_directory, workspace) => {
    calls.push({ method: "exportDiagnostics", workspace });
    if (holdDiagnostics) await holdDiagnostics();
    return { ok: true, diagnostics };
  };
  const context = {
    __dirname: join(main, ".."), exports: {}, process,
    require: specifier => {
      if (specifier === "electron") return { app, BrowserWindow, dialog: { showOpenDialog: (...args) => pick(...args) }, ipcMain: { handle: (channel, fn) => commands.set(channel, fn) } };
      if (specifier === "./daemon") return { callDaemon, exportDiagnostics };
      return require(specifier === "./protocol" ? "../../dist-electron/protocol" : specifier);
    },
  };
  runInNewContext(readFileSync(main, "utf8") + "\nexports.openWindowForTest = openWindow;", context);
  context.exports.openWindowForTest();
  const senderFrame = win.webContents.mainFrame;
  const upload = commands.get("vanta:uploadExtension");
  const tree = commands.get("vanta:getBookmarkTree");
  const exportFromSettings = commands.get("vanta:exportDiagnostics");
  assert.equal((await exportFromSettings({ senderFrame: { ...senderFrame } })).error, "unauthorized");
  assert.equal((await exportFromSettings({ senderFrame }, { input: "/tmp/Crashpad" })).error, "invalid_argument");
  assert.deepEqual(callsTo("exportDiagnostics"), []);
  assert.deepEqual(await exportFromSettings({ senderFrame }, undefined, id), { ok: true, diagnostics });
  assert.deepEqual(callsTo("exportDiagnostics"), [{ method: "exportDiagnostics", workspace: id }]);
  assert.equal((await tree({ senderFrame: { ...senderFrame } }, id)).error, "unauthorized");
  assert.equal((await tree({ senderFrame }, "../profile")).error, "invalid_argument");
  assert.equal((await upload({ senderFrame }, "/tmp/injected.crx")).error, "invalid_argument");
  pick = async () => ({ canceled: true, filePaths: [] });
  assert.equal((await upload({ senderFrame })).error, "invalid_argument");
  const path = "/tmp/native-fixture.crx";
  pick = async () => {
    active = { ...activeState, account: randomUUID() };
    return { canceled: false, filePaths: [path] };
  };
  assert.equal((await upload({ senderFrame })).error, "unauthorized");
  assert.deepEqual(callsTo("uploadExtension"), []);
  pick = async () => ({ canceled: false, filePaths: [path] });
  assert.equal((await upload({ senderFrame })).ok, true);
  assert.deepEqual(callsTo("uploadExtension"), [{ method: "uploadExtension", path, expectedAccount: active.account }]);
  assert.equal((await tree({ senderFrame }, id)).ok, true);
  assert.deepEqual(callsTo("getBookmarkTree"), [{ method: "getBookmarkTree", profileId: id }]);
  let releaseTree;
  const started = new Promise(resolve => { holdTree = () => new Promise(done => { releaseTree = done; resolve(); }); });
  const stale = tree({ senderFrame }, id);
  await started;
  let releaseDiagnostics;
  const exporting = new Promise(resolve => { holdDiagnostics = () => new Promise(done => { releaseDiagnostics = done; resolve(); }); });
  const staleExport = exportFromSettings({ senderFrame }, undefined, id);
  await exporting;
  assert.equal((await commands.get("vanta:logout")({ senderFrame }, true)).ok, true);
  releaseTree();
  releaseDiagnostics();
  assert.equal((await stale).error, "unauthorized");
  assert.equal((await staleExport).error, "unauthorized");
});

test("settings validate grants and disclose a client credential only to its issuing request", () => {
  const { settingsRequest } = require("../../dist-electron/protocol");
  const settings = { workspace: id, authGeneration: 1, origin: null, storageKey: "legacy", access: "read", profileIds: [id] };
  const input = { access: "read", authGeneration: 1, profiles: [{ id, name: "Chosen" }] };
  const grant = settingsRequest("setMcpAccess", input);
  assert.deepEqual(grant, { method: "setMcpAccess", ...input });
  assert.equal(settingsRequest("setMcpAccess", { ...input, token: "forged" }), undefined);
  assert.equal(settingsRequest("setMcpAccess", { ...input, profiles: [{ id: "../private", name: "bad" }] }), undefined);
  const mcpConfig = { mcpServers: { vanta: { command: "/app/vanta-daemon", args: ["mcp"],
    env: { VANTA_IPC_DIR: "/data/ipc", VANTA_MCP_TOKEN: "b".repeat(64) } } } };
  const raw = { ok: true, state, settings: { ...settings, refreshToken: "private" }, mcpConfig };
  assert.deepEqual(decodeDaemonReply(raw, { method: "getDesktopSettings" }), { ok: true, state, settings });
  assert.deepEqual(decodeDaemonReply(raw, grant).mcpConfig, mcpConfig);
  assert.throws(() => decodeDaemonReply({ ...raw, settings: { ...settings, storageKey: "../other" } }, grant));
});
