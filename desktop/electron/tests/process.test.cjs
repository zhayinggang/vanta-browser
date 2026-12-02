const test = require("node:test");
const assert = require("node:assert/strict");
const { profileId, decodeReply, runtimeRequest } = require("../../dist-electron/protocol");
const { randomUUID } = require("node:crypto");
const id = randomUUID();
const state = { account: null, profiles: [], sync: null };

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
