const test = require("node:test");
const assert = require("node:assert/strict");
const { decodeReply, loginInput } = require("../dist-electron/protocol");

test("preload projections omit secret fields", () => {
  const state = { account: "test", token: "private", sync: null,
    profiles: [{ id: "1", name: "Work", bookmarkMode: "account_shared", proxy: "private" }] };
  const result = decodeReply({ ok: true, state });
  assert.deepEqual(result.state, { account: "test", sync: null,
    profiles: [{ id: "1", name: "Work", bookmarkMode: "account_shared" }] });
});
test("signed-out snapshots cannot carry account data", () => {
  assert.throws(() => decodeReply({ ok: true, state: { account: null, profiles: [{}], sync: null } }));
  assert.deepEqual(decodeReply({ ok: false, error: "unauthorized" }), { ok: false, error: "unauthorized" });
});
test("only recognized login methods and fields cross IPC", () => {
  assert.equal(loginInput({ method: "otp", target: "me", code: "a" }), undefined);
  assert.deepEqual(loginInput({ method: "password", account: "me", password: "x", url: "ignored" }),
    { method: "password", account: "me", password: "x" });
});
