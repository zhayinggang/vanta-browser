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

test("T-304: first-login bookmark conflict modal preserves local tree until choice, four sync states & retry", async ({ page }) => {
  await page.addInitScript(() => {
    let currentState: {
      account: string | null;
      profiles: Array<{ id: string; name: string; bookmarkMode: "account_shared" | "profile_isolated" }>;
      sync: { phase: "synced" | "syncing" | "offline_pending" | "failed"; pending: number; lastSuccessMs: number | null } | null;
    } = {
      account: null,
      profiles: [],
      sync: null,
    };
    let nextSyncReply:
      | { ok: true; state: typeof currentState }
      | { ok: false; error: "sync_failed" } = {
      ok: true,
      state: currentState,
    };

    (window as unknown as Record<string, unknown>).__setNextSync = (
      mode: "failed" | "offline_pending" | "syncing" | "synced"
    ) => {
      if (mode === "failed") {
        nextSyncReply = { ok: false, error: "sync_failed" };
      } else {
        currentState = {
          ...currentState,
          sync: {
            phase: mode,
            pending: mode === "offline_pending" ? 3 : mode === "syncing" ? 1 : 0,
            lastSuccessMs: mode === "synced" ? Date.UTC(2026, 11, 2, 10, 0, 0) : null,
          },
        };
        nextSyncReply = { ok: true, state: currentState };
      }
    };

    (window as unknown as Record<string, unknown>).vanta = {
      async state() {
        return { ok: true, state: currentState };
      },
      async login() {
        currentState = {
          account: "alice@vanta.dev",
          profiles: [{ id: "p-1", name: "云端主环境", bookmarkMode: "account_shared" }],
          sync: { phase: "offline_pending", pending: 2, lastSuccessMs: null },
        };
        return { ok: true, state: currentState };
      },
      async requestOtp() {
        return { ok: true, state: currentState };
      },
      async logout() {
        currentState = { account: null, profiles: [], sync: null };
        return { ok: true, state: currentState };
      },
      async syncNow() {
        return nextSyncReply;
      },
      async startProfile(profileId: string) {
        return {
          ok: true,
          state: currentState,
          process: { profileId, status: "running", generation: "g1", pid: 1001, readyMs: 300 },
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
  await page.getByRole("button", { name: "账号与安全" }).click();
  await page.locator("#account").fill("alice@vanta.dev");
  await page.locator("#secret").fill("strong-pass-123");
  await page.locator("form.login-form").getByRole("button", { name: "登录", exact: true }).click();

  // First-login modal opens automatically
  const modal = page.getByRole("dialog", { name: "首次登录书签冲突处理" });
  await expect(modal).toBeVisible();
  await expect(modal).toContainText("在您做出明确选择前，本地书签树不会被替换");

  // Dismiss without choosing -> local tree stays intact on Bookmarks page
  await modal.getByRole("button", { name: "暂不处理（保留本地树）" }).click();
  await expect(modal).toHaveCount(0);

  await page.getByRole("button", { name: "书签云同步" }).click();
  await expect(page.locator(".tree")).toContainText("本地工作台 · 内部文档");
  await expect(page.locator(".tree")).not.toContainText("Vanta 控制台 · 生产集群");
  await expect(page.locator(".sync-bar")).toContainText("离线待同步");
  await expect(page.locator(".sync-bar")).toContainText("2 项待上传");

  // Reopen modal, simulate sync failure -> local tree still unreplaced
  await page.evaluate(() => (window as unknown as { __setNextSync: (m: string) => void }).__setNextSync("failed"));
  await page.getByRole("button", { name: "选择合并或覆盖" }).click();
  await expect(modal).toBeVisible();
  await modal.getByRole("button", { name: "合并到账号书签" }).click();
  await expect(modal.getByRole("alert")).toContainText("本地书签树保持未替换");

  // Now allow sync to succeed -> choose merge -> both local and cloud items visible, synced state shown
  await page.evaluate(() => (window as unknown as { __setNextSync: (m: string) => void }).__setNextSync("synced"));
  await modal.getByRole("button", { name: "合并到账号书签" }).click();
  await expect(modal).toHaveCount(0);
  await expect(page.locator(".tree")).toContainText("本地工作台 · 内部文档");
  await expect(page.locator(".tree")).toContainText("Vanta 控制台 · 生产集群");
  await expect(page.locator(".sync-bar")).toContainText("已同步");
  await expect(page.locator(".sync-bar")).toContainText("最近同步于");

  // Test syncing state disables button
  await page.evaluate(() => (window as unknown as { __setNextSync: (m: string) => void }).__setNextSync("syncing"));
  await page.locator(".sync-bar").getByRole("button", { name: "立即同步" }).click();
  await expect(page.locator(".sync-bar")).toContainText("同步中");
  await expect(page.locator(".sync-bar").getByRole("button", { name: "同步中…" })).toBeDisabled();
});

test("T-304: failed sync shows retry button, overwrite replaces local tree & logout clearLocalData prompt", async ({ page }) => {
  await page.addInitScript(() => {
    const logoutCalls: boolean[] = [];
    (window as unknown as Record<string, unknown>).__logoutCalls = logoutCalls;
    let currentState: {
      account: string | null;
      profiles: Array<{ id: string; name: string; bookmarkMode: "account_shared" | "profile_isolated" }>;
      sync: { phase: "synced" | "syncing" | "offline_pending" | "failed"; pending: number; lastSuccessMs: number | null } | null;
    } = {
      account: "bob@vanta.dev",
      profiles: [],
      sync: { phase: "failed", pending: 4, lastSuccessMs: null },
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
      async logout(clearLocalData: boolean) {
        logoutCalls.push(clearLocalData);
        currentState = { account: null, profiles: [], sync: null };
        return { ok: true, state: currentState };
      },
      async syncNow() {
        currentState = {
          ...currentState,
          sync: { phase: "synced", pending: 0, lastSuccessMs: Date.UTC(2026, 11, 2, 11, 30, 0) },
        };
        return { ok: true, state: currentState };
      },
      async startProfile(profileId: string) {
        return {
          ok: true,
          state: currentState,
          process: { profileId, status: "running", generation: "g1", pid: 1002, readyMs: 220 },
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
  // First-login modal opens; dismiss first so we can check failed state + retry button
  const modal = page.getByRole("dialog", { name: "首次登录书签冲突处理" });
  await expect(modal).toBeVisible();
  await modal.getByRole("button", { name: "暂不处理（保留本地树）" }).click();

  await expect(page.locator(".sync-bar")).toContainText("同步异常");
  await expect(page.locator(".sync-bar")).toContainText("4 项待上传");
  await expect(page.locator(".sync-bar").getByRole("button", { name: "重试同步" })).toBeVisible();

  // Check Account page logout warning with 4 pending items before syncing
  await page.getByRole("button", { name: "账号与安全" }).click();
  await expect(page.locator(".notice-banner")).toContainText("4 项待同步操作");
  await page.getByLabel("清除本地账号书签和待同步操作").check();
  await expect(page.locator(".warn-banner")).toContainText("永久丢弃 4 项待同步操作");

  // Go to Bookmarks and choose "以云端覆盖本地"
  await page.getByRole("button", { name: "书签云同步" }).click();
  await page.getByRole("button", { name: "选择合并或覆盖" }).click();
  await modal.getByRole("button", { name: "以云端覆盖本地" }).click();
  await expect(page.locator(".tree")).toContainText("Vanta 控制台 · 生产集群");
  await expect(page.locator(".tree")).not.toContainText("本地工作台 · 内部文档");

  // Logout with clearLocalData = true
  await page.getByRole("button", { name: "账号与安全" }).click();
  await page.getByLabel("清除本地账号书签和待同步操作").check();
  await page.getByRole("button", { name: "退出登录" }).click();
  await expect(page.getByRole("heading", { name: "登录 Vanta" })).toBeVisible();

  const logoutCalls = await page.evaluate(
    () => (window as unknown as { __logoutCalls: boolean[] }).__logoutCalls
  );
  expect(logoutCalls).toEqual([true]);
});
