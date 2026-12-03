import { test, expect } from "@playwright/test";
import { configurePlaywrightBrowser, startDistServer } from "./support/app-server";

configurePlaywrightBrowser(test);

let server: { url: string; close(): Promise<void> };

test.beforeAll(async () => {
  server = await startDistServer();
});

test.afterAll(async () => {
  await server.close();
});

test("cloud profiles saved in the editor stay out of the signed-out environment list", async ({ page }) => {
  await page.addInitScript(() => {
    const owner = crypto.randomUUID();
    localStorage.setItem("vanta.bookmarkInitChoice.v1", JSON.stringify({ [owner]: "merge" }));
    let account: string | null = owner;
    let profiles: Array<{ id: string; name: string; bookmarkMode: string }> = [];
    const reply = () => ({ ok: true, state: { account, profiles, sync: null } });
    (window as unknown as Record<string, unknown>).vanta = {
      state: reply,
      setProfileRuntime: reply,
      profileStatus: (profileId: string) => ({ ...reply(), process: { profileId, status: "stopped" } }),
      saveProfile(input: { name: string; bookmarkMode: string }) {
        const saved = { id: crypto.randomUUID(), name: input.name, bookmarkMode: input.bookmarkMode };
        profiles = [saved];
        return { ...reply(), data: saved };
      },
      logout() {
        account = null;
        profiles = [];
        return reply();
      },
    };
  });
  await page.goto(server.url);
  await page.getByRole("button", { name: /新建环境/ }).click();
  await page.locator("#ed-name").fill("账号专属环境");
  await page.getByRole("button", { name: "保存并写入内核配置" }).click();
  const cloud = page.getByText("账号专属环境", { exact: true });
  await expect(cloud).toBeVisible();
  await page.getByRole("button", { name: "账号与安全" }).click();
  await page.getByRole("button", { name: "退出登录" }).click();
  await expect(page.getByRole("heading", { name: "登录 Vanta" })).toBeVisible();
  await page.getByRole("navigation").getByRole("button", { name: /^指纹环境/ }).click();
  await expect(page.getByText("本地默认隔离环境", { exact: true })).toBeVisible();
  await expect(cloud).toHaveCount(0);
});

test("T-303: profile CRUD, template apply, proxy/fingerprint validation & prefill", async ({ page }) => {
  const cspErrors: string[] = [];
  page.on("console", msg => {
    if (msg.type() === "error" && msg.text().includes("Content Security Policy")) {
      cspErrors.push(msg.text());
    }
  });
  page.on("pageerror", err => cspErrors.push(err.message));

  await page.addInitScript(() => {
    const savedCalls: Array<{ profileId: string; input: unknown }> = [];
    const baseState = { account: null, profiles: [], sync: null };
    (window as unknown as Record<string, unknown>).__savedCalls = savedCalls;
    (window as unknown as Record<string, unknown>).vanta = {
      async state() {
        return { ok: true, state: baseState };
      },
      async login() {
        return { ok: false, error: "unauthorized" };
      },
      async requestOtp() {
        return { ok: true, state: baseState };
      },
      async logout() {
        return { ok: true, state: baseState };
      },
      async syncNow() {
        return { ok: true, state: baseState };
      },
      async startProfile(profileId: string) {
        return {
          ok: true,
          state: baseState,
          process: { profileId, status: "running", generation: "g1", pid: 4242, readyMs: 486 },
        };
      },
      async stopProfile(profileId: string) {
        return {
          ok: true,
          state: baseState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async profileStatus(profileId: string) {
        return {
          ok: true,
          state: baseState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async setProfileRuntime(profileId: string, input: unknown) {
        savedCalls.push({ profileId, input });
        return { ok: true, state: baseState };
      },
      onOpenAccount() {
        return () => {};
      },
    };
  });

  await page.goto(server.url);
  await expect(page.getByRole("heading", { name: "指纹环境" })).toBeVisible();

  // 1. Apply a built-in template from Templates page
  await page.getByRole("button", { name: "指纹模板库" }).click();
  await expect(page.getByRole("heading", { name: "指纹模板库" })).toBeVisible();
  const jpCard = page.locator("article", { hasText: "东京跨境办公模板 (macOS)" });
  await jpCard.getByRole("button", { name: "以此创建环境" }).click();

  await expect(page.getByRole("heading", { name: "新建指纹环境" })).toBeVisible();
  await page.locator("#ed-name").fill("JP-Shop-01");

  // 2. Proxy & WebRTC validation: proxy_only without proxy must show error
  await page.getByRole("tab", { name: "2. 内核指纹维度" }).click();
  await expect(page.locator("#ed-tz")).toHaveValue("Asia/Tokyo");
  await expect(page.locator("#ed-lang")).toHaveValue("ja-JP, ja, en-US");
  await page.locator("#ed-webrtc").selectOption("proxy_only");
  await page.getByRole("button", { name: "保存并写入内核配置" }).click();
  await expect(page.getByRole("alert")).toContainText("必须先配置代理服务器");

  // 3. SOCKS5 with credentials must be rejected
  await page.locator("#ed-proto").selectOption("socks5");
  await page.locator("#ed-host").fill("127.0.0.1");
  await page.locator("#ed-port").fill("1080");
  await page.locator("#ed-user").fill("alice");
  await page.getByRole("button", { name: "保存并写入内核配置" }).click();
  await expect(page.getByRole("alert")).toContainText("带账密的 SOCKS5 代理当前暂不支持");

  // 4. Switch to HTTP proxy with valid port + UA + allowlist fonts and save
  await page.locator("#ed-proto").selectOption("http");
  await page.locator("#ed-port").fill("8081");
  await page.locator("#ed-pass").fill("secret-pass");
  await page.getByRole("tab", { name: "2. 内核指纹维度" }).click();
  await page.getByLabel("自定义 Vanta 产品标识 UA 与 Client Hints（主文档 / iframe / Worker 一致）").check();
  await page.locator("#ed-ua-ver").fill("1.3.0");
  await page.locator("#ed-font-mode").selectOption("allowlist");
  await page.locator("#ed-font-list").fill("Helvetica, Menlo");

  await page.getByRole("button", { name: "保存并写入内核配置" }).click();
  await expect(page.getByRole("heading", { name: "指纹环境" })).toBeVisible();
  await expect(page.locator(".profile-row", { hasText: "JP-Shop-01" })).toBeVisible();

  // Verify real IPC payload and that password is NOT stored in localStorage
  const savedCalls = await page.evaluate(
    () => (window as unknown as { __savedCalls: Array<{ profileId: string; input: Record<string, unknown> }> }).__savedCalls
  );
  expect(savedCalls).toHaveLength(1);
  expect(savedCalls[0].input).toMatchObject({
    proxy: { scheme: "http", host: "127.0.0.1", port: 8081, username: "alice", password: "secret-pass" },
    fingerprint: {
      schema_version: 1,
      languages: ["ja-JP", "ja", "en-US"],
      timezone: "Asia/Tokyo",
      webrtc_policy: "proxy_only",
      user_agent: { product_version: "1.3.0", platform: "macOS", chromium_major: 159 },
      font_families: ["Helvetica", "Menlo"],
    },
  });
  const storedMeta = await page.evaluate(() => window.localStorage.getItem("vanta.profileMeta.v1") || "");
  expect(storedMeta).not.toContain("secret-pass");

  // 5. Re-open editor for JP-Shop-01 and verify non-sensitive fields are prefilled
  const jpRow = page.locator(".profile-row-wrap", { hasText: "JP-Shop-01" });
  await jpRow.getByRole("button", { name: "配置" }).click();
  await expect(page.getByRole("heading", { name: "配置环境 · JP-Shop-01" })).toBeVisible();
  await expect(page.locator("#ed-proto")).toHaveValue("http");
  await expect(page.locator("#ed-host")).toHaveValue("127.0.0.1");
  await expect(page.locator("#ed-port")).toHaveValue("8081");
  await expect(page.locator("#ed-pass")).toHaveValue("");
  await page.getByRole("tab", { name: "2. 内核指纹维度" }).click();
  await expect(page.locator("#ed-tz")).toHaveValue("Asia/Tokyo");
  await expect(page.locator("#ed-webrtc")).toHaveValue("proxy_only");
  await expect(page.locator("#ed-font-list")).toHaveValue("Helvetica, Menlo");
  await page.getByRole("button", { name: "返回列表" }).click();

  // 6. Delete local profile via confirmation dialog
  await jpRow.getByRole("button", { name: "删除" }).click();
  const dialog = page.getByRole("dialog", { name: "确认删除本地环境" });
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "确认删除" }).click();
  await expect(page.locator(".profile-row", { hasText: "JP-Shop-01" })).toHaveCount(0);

  expect(cspErrors).toEqual([]);
});

test("T-303: profile start/stop latency, launch failure retry & daemon reconnect recovery", async ({ page }) => {
  await page.addInitScript(() => {
    const baseState = { account: null, profiles: [], sync: null };
    let daemonOnline = false;
    let failFirstStart = true;
    const running = new Set<string>();

    (window as unknown as Record<string, unknown>).__setDaemonOnline = (online: boolean) => {
      daemonOnline = online;
    };

    (window as unknown as Record<string, unknown>).vanta = {
      async state() {
        if (!daemonOnline) return { ok: false, error: "unavailable" };
        return { ok: true, state: baseState };
      },
      async login() {
        return { ok: false, error: "unauthorized" };
      },
      async requestOtp() {
        return { ok: false, error: "unavailable" };
      },
      async logout() {
        return { ok: true, state: baseState };
      },
      async syncNow() {
        return { ok: true, state: baseState };
      },
      async startProfile(profileId: string) {
        if (!daemonOnline || failFirstStart) {
          failFirstStart = false;
          return { ok: false, error: "unavailable" };
        }
        running.add(profileId);
        return {
          ok: true,
          state: baseState,
          process: { profileId, status: "running", generation: "g2", pid: 9527, readyMs: 512 },
        };
      },
      async stopProfile(profileId: string) {
        running.delete(profileId);
        return {
          ok: true,
          state: baseState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async profileStatus(profileId: string) {
        if (!daemonOnline) return { ok: false, error: "unavailable" };
        return {
          ok: true,
          state: baseState,
          process: running.has(profileId)
            ? { profileId, status: "running", generation: "g2", pid: 9527, readyMs: 512 }
            : { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async setProfileRuntime() {
        return { ok: true, state: baseState };
      },
      onOpenAccount() {
        return () => {};
      },
    };
  });

  await page.goto(server.url);
  // Daemon initially disconnected -> visible error banner
  await expect(page.getByRole("alert")).toContainText("本地守护进程或浏览器内核未就绪");

  // Restore daemon and click reconnect
  await page.evaluate(() => (window as unknown as { __setDaemonOnline: (v: boolean) => void }).__setDaemonOnline(true));
  await page.getByRole("button", { name: "重新连接" }).click();
  await expect(page.getByRole("alert")).toHaveCount(0);

  // First launch fails -> per-row error + retry button visible
  const defaultRow = page.locator(".profile-row-wrap", { hasText: "本地默认隔离环境" });
  await defaultRow.getByRole("button", { name: "启动" }).click();
  await expect(defaultRow.locator(".row-error")).toContainText("启动或控制失败");

  // Retry launch succeeds -> running badge, PID and cold-start latency shown
  await defaultRow.getByRole("button", { name: "重试启动" }).click();
  await expect(defaultRow.locator(".row-error")).toHaveCount(0);
  await expect(defaultRow).toContainText("PID 9527");
  await expect(defaultRow).toContainText("冷启动 512 ms");
  await expect(defaultRow.getByRole("button", { name: "删除" })).toBeDisabled();

  // Stop profile -> returns to stopped state
  await defaultRow.getByRole("button", { name: "停止" }).click();
  await expect(defaultRow).toContainText("已停止");
  await expect(defaultRow.getByRole("button", { name: "删除" })).toBeEnabled();
});
