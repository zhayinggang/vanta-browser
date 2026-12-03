// macOS acceptance for the pinned kernel. Capture only a disposable profile's default NetLog.
const test = require("node:test");
const assert = require("node:assert/strict");
const { spawn, spawnSync } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const { once } = require("node:events");
const { mkdir, mkdtemp, readFile, rm, writeFile } = require("node:fs/promises");
const { createServer } = require("node:http");
const { tmpdir } = require("node:os");
const { isAbsolute, join } = require("node:path");
const { createInterface } = require("node:readline");
const { setTimeout: delay } = require("node:timers/promises");

const accountHosts = new Set([
  "accounts.google.com", "accounts.youtube.com", "oauth2.googleapis.com", "oauth2.mtls.googleapis.com",
  "oauthaccountmanager.googleapis.com", "oauthaccountmanager.mtls.googleapis.com",
  "accountcapabilities-pa.googleapis.com", "chromesync.googleapis.com",
]);

function identityEndpoint(value) {
  if (typeof value !== "string" || !value) return false;
  let url;
  try { url = new URL(value.includes("://") ? value : "https://" + value); }
  catch { return false; }
  if (accountHosts.has(url.hostname)) return true;
  if (url.hostname === "clients4.google.com") return /^\/chrome-sync(?:\/|$)/.test(url.pathname);
  return url.hostname === "www.googleapis.com" && /^\/(?:oauth2|reauth)(?:\/|$)/.test(url.pathname);
}

test("signed-out custom startup suppresses Google identity requests on an existing profile", { timeout: 55000 }, async t => {
  const kernel = process.env.VANTA_BROWSER_BIN;
  assert.ok(["darwin", "win32"].includes(process.platform), "run this check on macOS or Windows");
  assert.equal(process.env.VANTA_BROWSER_MODE, "custom");
  assert.ok(kernel && isAbsolute(kernel), "set VANTA_BROWSER_BIN to the built Chromium executable");
  const temp = await mkdtemp(join(process.platform === "win32" ? tmpdir() : "/tmp", "vanta-account-network-"));
  const id = randomUUID();
  const generation = randomUUID();
  const directory = join(temp, id);
  const prefs = join(directory, "Default", "Preferences");
  const netlog = join(temp, "netlog.json");
  let controlHits = 0;
  const controlPath = "/probe-" + randomUUID();
  const server = createServer((req, res) => {
    if (req.url === controlPath) controlHits++;
    res.writeHead(200, { "Content-Type": "text/plain" });
    res.end("local startup probe");
  });
  let child, exited, watchdog;
  t.after(async () => {
    clearTimeout(watchdog);
    if (child && child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    if (exited) await exited.catch(() => {});
    server.closeAllConnections();
    server.close();
    await rm(temp, { recursive: true, force: true });
  });

  await mkdir(join(directory, "Default"), { recursive: true, mode: 0o700 });
  await writeFile(prefs, JSON.stringify({ signin: { allowed: true } }), { mode: 0o600 });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const probe = "http://127.0.0.1:" + server.address().port + controlPath;

  // The observation flag is confined to this diagnostic launch. No background services
  // are suppressed by the test. Bootstrap uses the same inherited-pipe contract as the daemon.
  child = spawn(kernel, [
    "--user-data-dir=" + directory, "--vanta-launch-id=" + generation, "--log-net-log=" + netlog,
    "--no-first-run", "--no-default-browser-check", probe,
  ], { stdio: ["pipe", "pipe", "ignore"] });
  exited = once(child, "exit");
  watchdog = setTimeout(() => child.kill("SIGKILL"), 40000);
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  async function frame() {
    const { value, done } = await lines.next();
    assert.ok(!done, "custom kernel exited before completing the launch handshake");
    return JSON.parse(value);
  }
  assert.deepEqual(await frame(), { hello: generation, pid: child.pid });
  child.stdin.end(JSON.stringify({ version: 1, profileId: id, generation, runtime: {} }) + "\n");
  assert.deepEqual(await frame(), { ready: generation, pid: child.pid });
  const deadline = Date.now() + 6000;
  while (!controlHits && Date.now() < deadline) await delay(25);
  assert.ok(controlHits > 0, "local positive-control document did not load");
  await delay(10000);
  if (process.platform === "win32") {
    // Windows cannot deliver SIGTERM; taskkill without /F posts WM_CLOSE so the kernel flushes the NetLog.
    spawnSync("taskkill", ["/pid", String(child.pid)]);
  } else {
    child.kill("SIGTERM");
  }
  const [status, signal] = await exited;
  assert.ok(status === 0 || signal === "SIGTERM", "kernel did not shut down normally");

  const { events } = JSON.parse(await readFile(netlog, "utf8"));
  assert.ok(events.some(e => e.params?.url === probe), "positive-control URL missing from NetLog");
  const identityEvents = events.filter(({ params = {} }) =>
    [params.url, params.host, params.host_and_port, params.origin, params.destination].some(identityEndpoint));
  // Report counts only. Do not print individual requests, tokens, or the raw trace.
  assert.equal(identityEvents.length, 0, "Google identity/sync activity in startup NetLog");
  assert.equal(JSON.parse(await readFile(prefs, "utf8")).signin?.allowed, false, "previous browser sign-in setting remained enabled");
  t.diagnostic("Verified the local control request and a 10-second signed-out observation window");
});
