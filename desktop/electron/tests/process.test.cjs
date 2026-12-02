const test = require("node:test");
const assert = require("node:assert/strict");
const { profileId, decodeReply } = require("../../dist-electron/protocol");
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

test("preload delivers early account requests and removes unsubscribed listeners", async () => {
  const { EventEmitter } = require("node:events");
  const { readFileSync } = require("node:fs");
  const { runInNewContext } = require("node:vm");
  const ipcRenderer = new EventEmitter();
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
});
