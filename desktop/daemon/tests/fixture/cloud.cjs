"use strict";

// Loopback-only external providers and TLS proxy for the real API. The proxy
// shortens the SDK's advisory access-token TTL without touching the JWT.
const crypto = require("node:crypto");
const fs = require("node:fs");
const https = require("node:https");
const tls = require("node:tls");

const [caFile, cert, key, fixturePath, apiFile, otpFile] = process.argv.slice(2);
const ca = fs.readFileSync(caFile);
const fixture = fs.readFileSync(fixturePath);
const objects = new Map();
const dataKeys = new Map();
const issuedSecrets = new Set();
let firstRefresh;
let refreshes = 0;
let upgrades = 0;
let realtimePaused = false;
let apiPaused = false;
let offlineProbes = 0;
const realtimePeers = new Set();

function reply(response, status, body, headers = {}) {
  response.writeHead(status, { "content-length": body?.length ?? 0, ...headers });
  response.end(body);
}

function request(path, method, headers, callback) {
  const origin = new URL(fs.readFileSync(apiFile, "utf8"));
  return https.request(new URL(path, origin), { ca, method, headers }, callback);
}

function proxy(incoming, outgoing) {
  const upstream = request(incoming.url, incoming.method, incoming.headers, response => {
    const login = incoming.url === "/api/v1/auth/login";
    const refresh = incoming.url === "/api/v1/auth/refresh";
    if ((!login && !refresh) || response.statusCode !== 200) {
      outgoing.writeHead(response.statusCode, response.headers);
      response.pipe(outgoing);
      return;
    }
    const chunks = [];
    response.on("data", chunk => chunks.push(chunk));
    response.on("end", () => {
      const grant = JSON.parse(Buffer.concat(chunks));
      issuedSecrets.add(grant.access_token);
      issuedSecrets.add(grant.refresh_token);
      if (login) {
        firstRefresh ??= grant.refresh_token;
        grant.expires_in = 2;
      } else {
        refreshes++;
      }
      reply(outgoing, 200, Buffer.from(JSON.stringify(grant)), { "content-type": "application/json" });
    });
  });
  upstream.on("error", () => reply(outgoing, 502));
  incoming.pipe(upstream);
}

const server = https.createServer({
  ca, cert: fs.readFileSync(cert), key: fs.readFileSync(key), minVersion: "TLSv1.3",
}, async (incoming, outgoing) => {
  const url = new URL(incoming.url, "https://127.0.0.1");
  const path = url.pathname;
  if (path.startsWith("/api/") || path === "/healthz") {
    if (apiPaused) {
      if (path === "/healthz") offlineProbes++;
      reply(outgoing, 503);
      return;
    }
    proxy(incoming, outgoing);
    return;
  }
  try {
    if (path === "/exercise/status") {
      reply(outgoing, 200, Buffer.from(JSON.stringify({ refreshes, upgrades, offlineProbes })));
      return;
    }
    if (path === "/exercise/toggle-realtime" && incoming.method === "POST") {
      realtimePaused = !realtimePaused;
      if (realtimePaused) for (const peer of realtimePeers) peer.destroy();
      return reply(outgoing, 200, Buffer.from(JSON.stringify({ realtimePaused })));
    }
    if (path === "/exercise/toggle-api" && incoming.method === "POST") {
      apiPaused = !apiPaused;
      if (apiPaused) for (const peer of realtimePeers) peer.destroy();
      return reply(outgoing, 200, Buffer.from(JSON.stringify({ apiPaused })));
    }
    if (path === "/exercise/replay" && incoming.method === "POST" && firstRefresh) {
      const body = Buffer.from(JSON.stringify({ refresh_token: firstRefresh }));
      const upstream = request("/api/v1/auth/refresh", "POST", {
        "content-type": "application/json", "content-length": body.length,
      }, response => {
        response.resume();
        reply(outgoing, response.statusCode);
      });
      upstream.on("error", () => reply(outgoing, 502));
      upstream.end(body);
      return;
    }
    const chunks = [];
    for await (const chunk of incoming) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    if (path === "/exercise/audit" && incoming.method === "POST") {
      const audit = JSON.parse(body);
      const redacted = issuedSecrets.size > 0 && ![...issuedSecrets].some(secret => audit.includes(secret));
      return reply(outgoing, 200, Buffer.from(JSON.stringify({ redacted })));
    }
    if (path === "/otp" && incoming.headers.authorization === "Bearer fixture-gateway") {
      const message = JSON.parse(body);
      if (message.purpose !== "login" || !/^\d{6}$/.test(message.code)) return reply(outgoing, 400);
      fs.writeFileSync(otpFile, message.code, { mode: 0o600 });
      return reply(outgoing, 204);
    }
    if (path.startsWith("/catalog/") && incoming.method === "GET") {
      return reply(outgoing, 200, fixture);
    }
    if (path.startsWith("/v1/transit/") && incoming.headers["x-vault-token"] === "fixture-vault") {
      const input = JSON.parse(body);
      let data;
      if (path.startsWith("/v1/transit/datakey/plaintext/") && input.bits === 256) {
        const ciphertext = "vault:v1:" + crypto.randomBytes(20).toString("hex");
        const plaintext = crypto.randomBytes(32).toString("base64");
        dataKeys.set(ciphertext, plaintext);
        data = { ciphertext, plaintext };
      } else if (path.startsWith("/v1/transit/decrypt/") && dataKeys.has(input.ciphertext)) {
        data = { plaintext: dataKeys.get(input.ciphertext) };
      } else {
        return reply(outgoing, 400);
      }
      return reply(outgoing, 200, Buffer.from(JSON.stringify({ data })));
    }
    if (path.startsWith("/vanta-test/extensions/")) {
      const current = objects.get(path);
      if (incoming.method === "PUT" && incoming.headers.authorization?.startsWith("AWS4-")) {
        if (current) return reply(outgoing, 412);
        const digest = crypto.createHash("sha256").update(body);
        const checksum = digest.copy().digest("base64");
        if (incoming.headers["x-amz-checksum-sha256"] !== checksum
            || !path.endsWith("/" + digest.digest("hex") + ".crx")) return reply(outgoing, 400);
        objects.set(path, { body, checksum });
        return reply(outgoing, 200);
      }
      if (current && incoming.method === "HEAD" && incoming.headers.authorization?.startsWith("AWS4-")) {
        return reply(outgoing, 200, null, {
          "content-length": current.body.length, "x-amz-checksum-sha256": current.checksum,
        });
      }
      if (current && incoming.method === "GET" && url.searchParams.has("X-Amz-Signature")) {
        return reply(outgoing, 200, current.body);
      }
    }
    reply(outgoing, 404);
  } catch {
    reply(outgoing, 500);
  }
});

server.on("upgrade", (incoming, downstream, head) => {
  if (realtimePaused || apiPaused) {
    downstream.end("HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n");
    return;
  }
  realtimePeers.add(downstream);
  const origin = new URL(fs.readFileSync(apiFile, "utf8"));
  const upstream = tls.connect({ ca, host: origin.hostname, port: Number(origin.port), minVersion: "TLSv1.3" });
  upstream.once("secureConnect", () => {
    upgrades++;
    const headers = incoming.rawHeaders.reduce((lines, value, index) => (
      index % 2 ? lines + ": " + value + "\r\n" : lines + value
    ), "");
    upstream.write(`${incoming.method} ${incoming.url} HTTP/1.1\r\n${headers}\r\n`);
    if (head.length) upstream.write(head);
    downstream.pipe(upstream).pipe(downstream);
  });
  upstream.on("error", () => downstream.destroy());
  downstream.on("error", () => upstream.destroy());
  downstream.on("close", () => {
    realtimePeers.delete(downstream);
    upstream.destroy();
  });
  upstream.on("close", () => downstream.destroy());
});
server.listen(0, "127.0.0.1", () => process.stdout.write(String(server.address().port) + "\n"));
