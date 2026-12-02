// Explicit real-browser acceptance. Requires a GUI session and VANTA_BROWSER_BIN.
const test = require("node:test");
const assert = require("node:assert/strict");
const { mkdtemp, readFile, rm, stat } = require("node:fs/promises");
const { createServer } = require("node:http");
const { execFileSync, spawn, spawnSync } = require("node:child_process");
const { once } = require("node:events");
const { createHash, createHmac, randomBytes, randomUUID } = require("node:crypto");
const { createConnection } = require("node:net");
const { createInterface } = require("node:readline");
const { join, resolve } = require("node:path");
const { tmpdir } = require("node:os");
const { setTimeout: delay } = require("node:timers/promises");
const { callDaemon } = require("../../dist-electron/daemon");

async function until(predicate, label, limit = 5000) {
  const deadline = performance.now() + limit;
  do {
    if (await predicate()) return;
    await delay(25);
  } while (performance.now() < deadline);
  assert.fail(label);
}

async function checkClientAuthentication(root) {
  const suffix = createHash("sha256").update(root).digest("hex").slice(0, 24);
  const path = process.platform === "win32" ? "\\\\.\\pipe\\vanta-" + suffix : join(root, "daemon.sock");
  const key = await readFile(join(root, "daemon.key"));
  const nonce = randomBytes(32).toString("hex");
  let replay;
  try {
    for (const kind of ["valid", "replayed", "missing"]) {
      const socket = createConnection(path);
      const lines = createInterface({input: socket})[Symbol.asyncIterator]();
      try {
        await once(socket, "connect");
        socket.write(JSON.stringify({hello: 1, mutual: 1, nonce}) + "\n");
        const {value} = await lines.next();
        const {challenge, proof} = JSON.parse(value);
        const hmac = text => createHmac("sha256", key).update(text).digest("hex");
        assert.equal(proof, hmac("vanta-daemon-v1:" + nonce));
        if (kind === "valid") replay = hmac("vanta-client-v1:" + nonce + ":" + challenge);
        const request = {method: "profileStatus", profileId: randomUUID()};
        socket.write(JSON.stringify({id: nonce, request, clientProof: kind === "missing" ? undefined : replay}) + "\n");
        const response = await lines.next();
        if (kind === "valid") assert.equal(JSON.parse(response.value).process.status, "stopped");
        else assert.equal(response.done, true, "refuse process commands without this connection's proof");
      } finally {
        socket.destroy();
      }
    }
  } finally {
    key.fill(0);
  }
}

function trackedProcesses(pid) {
  if (process.platform === "win32") return [pid];
  const rows = execFileSync("ps", ["-axo", "pid=,ppid=,pgid="], {encoding: "utf8"})
    .trim().split("\n").map(row => row.trim().split(/\s+/).map(Number));
  const group = rows.find(([member]) => member === pid)?.[2];
  assert.notEqual(group, rows.find(([member]) => member === process.pid)?.[2]);
  const members = new Set(rows.filter(([, , pgid]) => pgid === group).map(([member]) => member));
  assert.ok(members.has(pid) && members.size > 1, "expected an independent process group");
  // Also observe descendants that created a separate process group.
  let previous;
  do {
    previous = members.size;
    for (const [member, parent] of rows) if (members.has(parent)) members.add(member);
  } while (members.size !== previous);
  return [...members];
}
function hasExited(pid) {
  try { process.kill(pid, 0); return false; }
  catch (error) { if (error.code === "ESRCH") return true; throw error; }
}

test("two fresh visible Chrome profiles route through separate proxies and are reaped", {timeout:40000}, async t => {
  const browser = process.env.VANTA_BROWSER_BIN;
  assert.ok(browser, "set VANTA_BROWSER_BIN to the installed Chrome or Chromium executable");
  const mode = process.env.VANTA_BROWSER_MODE || "stock";
  assert.ok(["stock", "custom"].includes(mode), "unknown browser mode");
  const daemon = process.env.VANTA_DAEMON_BIN || resolve(__dirname, "../../daemon/target/debug/vanta-daemon" + (process.platform === "win32" ? ".exe" : ""));
  const temp = await mkdtemp(join(process.platform === "win32" ? tmpdir() : "/tmp", "vanta-live-"));
  const root = join(temp,"ipc");
  const env = {...process.env, VANTA_IPC_DIR:root, VANTA_BROWSER_MODE:mode, VANTA_BROWSER_BIN:browser};
  const child = spawn(daemon, ["--parent-stdio"], {env,stdio:["pipe","ignore","inherit"]});
  const exited = once(child,"exit");
  const ids = [randomUUID(),randomUUID()];
  const proxies = [];
  t.after(async () => {
    child.stdin.end();
    await exited;
    for (const id of ids) {
      const cleaned = spawnSync(daemon,["clear-runtime",id],{env});
      assert.equal(cleaned.status,0,"test keychain cleanup");
    }
    for (const proxy of proxies) { proxy.closeAllConnections(); proxy.close(); }
    await rm(temp,{recursive:true,force:true});
  });
  await until(async()=> (await callDaemon(root,{method:"state"})).ok,"daemon unavailable");
  await checkClientAuthentication(root);
  if (process.platform !== "win32") {
    for (const [path,mode] of [[root,0o700],[join(root,"daemon.sock"),0o600],[join(root,"daemon.key"),0o600]])
      assert.equal((await stat(path)).mode & 0o777, mode);
  }
  const pids = [];
  const received = [new Set(),new Set()];
  for (const [i,id] of ids.entries()) {
    const password = randomBytes(24).toString("hex");
    const proxyProof = "Basic " + Buffer.from("probe:" + password).toString("base64");
    let challenges = 0, proxyCredentialsRejected = false, httpsAttempts = 0;
    const proxy = createServer((req,res)=>{
      if (req.url.startsWith("http://profile-probe.invalid/")) {
        if (mode === "custom" && req.headers["proxy-authorization"] !== proxyProof) {
          challenges++;
          if (req.headers["proxy-authorization"]) proxyCredentialsRejected = true;
          res.writeHead(407, {"Proxy-Authenticate": 'Basic realm="vanta-local-test"'});
          res.end();
          return;
        }
        received[i].add(req.url);
      }
      res.writeHead(200,{"Content-Type":"text/plain"});res.end("local proxy probe");
    });
    proxy.on("connect",(req,s)=>{
      if (req.url === "profile-probe.invalid:443") httpsAttempts++;
      s.destroy();
    });
    proxies.push(proxy);proxy.listen(0,"127.0.0.1");await once(proxy,"listening");
    const profile = {proxy:{scheme:"http",host:"127.0.0.1",port:proxy.address().port}};
    if (mode === "custom") {
      Object.assign(profile.proxy, {username: "probe", password});
    }
    const configured = spawnSync(daemon,["set-runtime",id],{env,input:JSON.stringify(profile)});
    assert.equal(configured.status,0,"system credential store provisioning");
    const start = performance.now();
    const reply = await callDaemon(root,{method:"startProfile",profileId:id});
    assert.equal(reply.ok,true,"browser launch failed");
    const elapsed = Math.ceil(performance.now()-start);
    t.diagnostic("fresh profile "+(i+1)+": IPC to visible window "+elapsed+" ms; daemon "+reply.process.readyMs+" ms");
    assert.ok(elapsed<=3000,"IPC to visible window took "+elapsed+" ms");
    pids.push(reply.process.pid);
    const repeated = await callDaemon(root,{method:"startProfile",profileId:id});
    assert.deepEqual(repeated.process,reply.process);
    const url = "http://profile-probe.invalid/"+id;
    const open = spawn(browser,["--user-data-dir="+join(root,"local-profiles",id),url],{stdio:"ignore"});
    assert.equal((await once(open,"exit"))[0],0);
    try {
      await until(()=>received[i].has(url),"profile did not use its own loopback proxy");
    } finally {
      t.diagnostic("profile "+(i+1)+" proxy challenges "+challenges+", incorrect credentials "+
        proxyCredentialsRejected+", HTTPS upgrade attempts "+httpsAttempts);
    }
    if (mode === "custom") {
      assert.ok(challenges > 0 && !proxyCredentialsRejected, "expected a successful proxy challenge on a fresh profile");
      const prefs = await readFile(join(root, "local-profiles", id, "Default", "Preferences"), "utf8");
      assert.ok(!prefs.includes(password) && !prefs.includes(proxyProof), "proxy credentials leaked into preferences");
    }
  }
  assert.notEqual(pids[0],pids[1]);
  assert.equal(received[0].has("http://profile-probe.invalid/"+ids[1]),false);
  assert.equal(received[1].has("http://profile-probe.invalid/"+ids[0]),false);
  for (const [i,id] of ids.entries()) {
    const members = trackedProcesses(pids[i]);
    const affected = i===0 ? "stopProfile" : "profileStatus";
    if(i===1) process.kill(pids[i],"SIGKILL");
    await until(async()=> (await callDaemon(root,{method:affected,profileId:id})).process?.status==="stopped","profile still running");
    await until(() => members.every(hasExited), "browser process group survived");
  }
  const restarted = await callDaemon(root,{method:"startProfile",profileId:ids[0]});
  assert.equal(restarted.ok,true);
  const owned = trackedProcesses(restarted.process.pid);
  child.kill("SIGKILL");
  await exited;
  await until(() => owned.every(hasExited), "browser process group survived loss of its daemon");
});
