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

test("T-305: upload private .crx, collect from Chrome Web Store, scope assignment & toggles", async ({ page }) => {
  await page.addInitScript(() => {
    window.localStorage.setItem(
      "vanta.bookmarkInitChoice.v1",
      JSON.stringify({ "admin@vanta.dev": "merge" })
    );
    const currentState = {
      account: "admin@vanta.dev",
      profiles: [
        { id: "prof-us", name: "US-Store-01", bookmarkMode: "account_shared" },
        { id: "prof-jp", name: "JP-Ops-02", bookmarkMode: "profile_isolated" },
      ],
      sync: { phase: "synced", pending: 0, lastSuccessMs: Date.UTC(2026, 11, 2, 12, 0, 0) },
    };
    (window as unknown as Record<string, unknown>).vanta = {
      async state() {
        return { ok: true, state: currentState };
      },
      async login() {
        return { ok: true, state: currentState };
      },
      async requestOtp() {
        return { ok: true, state: currentState };
      },
      async logout() {
        return { ok: true, state: { account: null, profiles: [], sync: null } };
      },
      async syncNow() {
        return { ok: true, state: currentState };
      },
      async startProfile(profileId: string) {
        return {
          ok: true,
          state: currentState,
          process: { profileId, status: "running", generation: "g1", pid: 2001, readyMs: 250 },
        };
      },
      async stopProfile(profileId: string) {
        return {
          ok: true,
          state: currentState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async profileStatus(profileId: string) {
        return {
          ok: true,
          state: currentState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async setProfileRuntime() {
        return { ok: true, state: currentState };
      },
      onOpenAccount() {
        return () => {};
      },
    };
  });

  await page.goto(server.url);
  await page.getByRole("button", { name: "自建插件中心" }).click();
  await expect(page.getByRole("heading", { name: "自建插件中心 (Manifest V3)" })).toBeVisible();

  // 1. Upload private .crx: reject non-.crx file first
  await page.getByRole("button", { name: "上传私有 .crx" }).click();
  const crxModal = page.getByRole("dialog", { name: "上传私有 .crx 扩展包" });
  await expect(crxModal).toBeVisible();
  await crxModal.locator("#ext-crx-file").setInputFiles({
    name: "malicious.zip",
    mimeType: "application/zip",
    buffer: Buffer.from("PK"),
  });
  await expect(crxModal.getByRole("alert")).toContainText("仅支持上传签名后的 .crx 扩展包文件");

  // Upload valid .crx assigned to specific profile
  await crxModal.locator("#ext-crx-file").setInputFiles({
    name: "audit-helper.crx",
    mimeType: "application/x-chrome-extension",
    buffer: Buffer.from("Cr24"),
  });
  await crxModal.locator("#ext-name").fill("内部审计助手");
  await crxModal.locator("#ext-version").fill("2.1.0");
  await crxModal.locator("#ext-scope").selectOption("profile_specific");
  await crxModal.getByRole("button", { name: "验证并上传" }).click();
  await expect(crxModal.getByRole("alert")).toContainText("请至少选择一个目标环境");

  await crxModal.getByLabel("US-Store-01").check();
  await crxModal.getByRole("button", { name: "验证并上传" }).click();
  await expect(crxModal).toHaveCount(0);

  const crxCard = page.locator("article.ext-card", { hasText: "内部审计助手" });
  await expect(crxCard).toBeVisible();
  await expect(crxCard).toContainText("指定环境（1）：US-Store-01");
  await expect(crxCard).toContainText("自动升级：关（手动确认）");

  // 2. Collect from Chrome Web Store: reject invalid URL, then accept valid URL
  await page.getByRole("button", { name: "从应用商店收藏" }).click();
  const storeModal = page.getByRole("dialog", { name: "从 Chrome Web Store 收藏扩展" });
  await storeModal.locator("#ext-store-url").fill("https://example.com/not-store");
  await storeModal.locator("#ext-name").fill("Bitwarden");
  await storeModal.getByRole("button", { name: "确认收藏" }).click();
  await expect(storeModal.getByRole("alert")).toContainText("请输入有效的 32 位 Chrome 扩展 ID");

  await storeModal
    .locator("#ext-store-url")
    .fill("https://chromewebstore.google.com/detail/bitwarden/nngceckbapebfimnlniiiahkandclblb");
  await storeModal.getByRole("button", { name: "确认收藏" }).click();
  await expect(storeModal).toHaveCount(0);

  const storeCard = page.locator("article.ext-card", { hasText: "Bitwarden" });
  await expect(storeCard).toBeVisible();
  await expect(storeCard).toContainText("账号全局自动安装");

  // 3. Toggle enabled & autoUpgrade switches
  const enableSwitch = storeCard.getByRole("switch", { name: "启用 Bitwarden" });
  await expect(enableSwitch).toHaveAttribute("aria-checked", "true");
  await enableSwitch.click();
  await expect(enableSwitch).toHaveAttribute("aria-checked", "false");

  const upgradeSwitch = storeCard.getByRole("switch", { name: "自动升级 Bitwarden" });
  await expect(upgradeSwitch).toHaveAttribute("aria-checked", "false");
  await upgradeSwitch.click();
  await expect(upgradeSwitch).toHaveAttribute("aria-checked", "true");
  await expect(storeCard).toContainText("自动升级：开");

  // 4. Reassign scope from global to specific profile
  await storeCard.getByRole("button", { name: "分配范围" }).click();
  const scopeModal = page.getByRole("dialog", { name: "调整分配范围 · Bitwarden" });
  await scopeModal.locator("#edit-ext-scope").selectOption("profile_specific");
  await scopeModal.getByLabel("JP-Ops-02").check();
  await scopeModal.getByRole("button", { name: "保存分配策略" }).click();
  await expect(storeCard).toContainText("指定环境（1）：JP-Ops-02");
});

test("T-305: authorization failure displays visible error on upload and toggle", async ({ page }) => {
  await page.addInitScript(() => {
    window.localStorage.setItem(
      "vanta.bookmarkInitChoice.v1",
      JSON.stringify({ "expired@vanta.dev": "merge" })
    );
    let stateCalls = 0;
    const initialState = {
      account: "expired@vanta.dev",
      profiles: [{ id: "prof-1", name: "Env-1", bookmarkMode: "account_shared" }],
      sync: { phase: "synced", pending: 0, lastSuccessMs: Date.UTC(2026, 11, 2, 12, 0, 0) },
    };
    (window as unknown as Record<string, unknown>).vanta = {
      async state() {
        stateCalls++;
        if (stateCalls === 1) return { ok: true, state: initialState };
        return { ok: false, error: "unauthorized" };
      },
      async login() {
        return { ok: false, error: "unauthorized" };
      },
      async requestOtp() {
        return { ok: false, error: "unauthorized" };
      },
      async logout() {
        return { ok: true, state: { account: null, profiles: [], sync: null } };
      },
      async syncNow() {
        return { ok: false, error: "unauthorized" };
      },
      async startProfile(profileId: string) {
        return {
          ok: true,
          state: initialState,
          process: { profileId, status: "running", generation: "g1", pid: 2002, readyMs: 250 },
        };
      },
      async stopProfile(profileId: string) {
        return {
          ok: true,
          state: initialState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async profileStatus(profileId: string) {
        return {
          ok: true,
          state: initialState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      async setProfileRuntime() {
        return { ok: false, error: "unauthorized" };
      },
      onOpenAccount() {
        return () => {};
      },
    };
  });

  await page.goto(server.url);
  await page.getByRole("button", { name: "自建插件中心" }).click();

  // Attempt to collect extension when token is expired/revoked -> visible auth error
  await page.getByRole("button", { name: "从应用商店收藏" }).click();
  const storeModal = page.getByRole("dialog", { name: "从 Chrome Web Store 收藏扩展" });
  await storeModal.locator("#ext-store-url").fill("cjpalhdlnbpafiamejdnhcphjbkeiagm");
  await storeModal.locator("#ext-name").fill("Test Auth Fail Ext");
  await storeModal.getByRole("button", { name: "确认收藏" }).click();
  await expect(storeModal.getByRole("alert")).toContainText("授权校验失败");
  await storeModal.getByRole("button", { name: "取消" }).click();

  // Signed-out warning banner is now visible and toggling also shows visible auth error
  await expect(page.locator(".warn-banner")).toContainText("当前处于未登录状态");
  const firstSwitch = page.getByRole("switch", { name: "启用 uBlock Origin Lite" });
  await firstSwitch.click();
  await expect(page.getByRole("alert")).toContainText("授权校验失败");
});
