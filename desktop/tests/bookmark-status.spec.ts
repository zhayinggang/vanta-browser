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
  await expect(page.locator(".tree")).not.toContainText("Vexel 控制台 · 生产集群");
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
  await expect(page.locator(".tree")).toContainText("Vexel 控制台 · 生产集群");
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
  await expect(page.locator(".tree")).toContainText("Vexel 控制台 · 生产集群");
  await expect(page.locator(".tree")).not.toContainText("本地工作台 · 内部文档");

  // Logout with clearLocalData = true
  await page.getByRole("button", { name: "账号与安全" }).click();
  await page.getByLabel("清除本地账号书签和待同步操作").check();
  await page.getByRole("button", { name: "退出登录" }).click();
  await expect(page.getByRole("heading", { name: "登录 Vexel" })).toBeVisible();

  const logoutCalls = await page.evaluate(
    () => (window as unknown as { __logoutCalls: boolean[] }).__logoutCalls
  );
  expect(logoutCalls).toEqual([true]);
});

test("T-304: onSyncStatusChanged push, resolveInitialBookmarks(merge/overwrite), getBookmarkTree nodes & onAuthStateChanged(revoked)", async ({ page }) => {
  const cspErrors: string[] = [];
  page.on("console", msg => {
    if (msg.type() === "error" && msg.text().includes("Content Security Policy")) {
      cspErrors.push(msg.text());
    }
  });
  page.on("pageerror", err => cspErrors.push(err.message));

  await page.addInitScript(() => {
    const owner = "sync@vanta.dev";
    window.localStorage.setItem(
      "vanta.bookmarkInitChoice.v1",
      JSON.stringify({ [owner]: "merge" })
    );

    const resolveCalls: Array<{ choice: string; profileId?: string }> = [];
    const treeCalls: Array<string | undefined> = [];
    const syncListeners = new Set<(event: unknown) => void>();
    const authListeners = new Set<(state: unknown) => void>();

    let currentState = {
      account: owner as string | null,
      profiles: [
        { id: "prof-iso", name: "Isolated-Env", bookmarkMode: "profile_isolated" as const },
      ],
      sync: {
        phase: "synced" as "synced" | "syncing" | "offline_pending" | "failed",
        pending: 0,
        lastSuccessMs: Date.UTC(2026, 11, 4, 9, 0, 0) as number | null,
        awaitingInitialChoice: false,
      } as {
        phase: "synced" | "syncing" | "offline_pending" | "failed";
        pending: number;
        lastSuccessMs: number | null;
        awaitingInitialChoice?: boolean;
      } | null,
    };

    const mergeTree = [
      { id: "root-bar", parentId: null, rootKind: "bookmark_bar", nodeType: "folder", title: "Bookmark Bar", url: null, rankKey: "a" },
      { id: "root-other", parentId: null, rootKind: "other", nodeType: "folder", title: "Other Bookmarks", url: null, rankKey: "b" },
      { id: "n-cloud", parentId: "root-bar", rootKind: null, nodeType: "url", title: "SDK 云端书签", url: "https://cloud.vanta.dev", rankKey: "a1" },
      { id: "n-local", parentId: "root-bar", rootKind: null, nodeType: "url", title: "本地合并书签", url: "https://local.vanta.dev", rankKey: "a2" },
      { id: "n-folder", parentId: "root-other", rootKind: null, nodeType: "folder", title: "归档文件夹", url: null, rankKey: "b1" },
      { id: "n-nested", parentId: "n-folder", rootKind: null, nodeType: "url", title: "嵌套子书签", url: "https://nested.vanta.dev", rankKey: "b1a" },
    ];
    const overwriteTree = [
      { id: "root-bar", parentId: null, rootKind: "bookmark_bar", nodeType: "folder", title: "Bookmark Bar", url: null, rankKey: "a" },
      { id: "root-other", parentId: null, rootKind: "other", nodeType: "folder", title: "Other Bookmarks", url: null, rankKey: "b" },
      { id: "n-cloud", parentId: "root-bar", rootKind: null, nodeType: "url", title: "SDK 云端书签", url: "https://cloud.vanta.dev", rankKey: "a1" },
    ];
    const isolatedTree = [
      { id: "iso-bar", parentId: null, rootKind: "bookmark_bar", nodeType: "folder", title: "Bookmark Bar", url: null, rankKey: "a" },
      { id: "iso-other", parentId: null, rootKind: "other", nodeType: "folder", title: "Other Bookmarks", url: null, rankKey: "b" },
      { id: "iso-1", parentId: "iso-bar", rootKind: null, nodeType: "url", title: "独立环境专属书签", url: "https://iso.vanta.dev", rankKey: "a1" },
    ];

    let sharedTree = mergeTree;

    (window as unknown as Record<string, unknown>).__resolveCalls = resolveCalls;
    (window as unknown as Record<string, unknown>).__treeCalls = treeCalls;
    (window as unknown as Record<string, unknown>).__emitSyncStatus = (event: unknown) => {
      for (const listener of syncListeners) listener(event);
    };
    (window as unknown as Record<string, unknown>).__emitAuthState = (state: unknown) => {
      for (const listener of authListeners) listener(state);
    };

    (window as unknown as Record<string, unknown>).vanta = {
      async state() {
        return { ok: true, state: currentState };
      },
      async resolveInitialBookmarks(choice: "merge" | "overwrite", profileId?: string) {
        resolveCalls.push({ choice, profileId });
        sharedTree = choice === "merge" ? mergeTree : overwriteTree;
        currentState = {
          ...currentState,
          sync: {
            phase: "synced",
            pending: 0,
            lastSuccessMs: Date.UTC(2026, 11, 4, 10, 0, 0),
            awaitingInitialChoice: false,
          },
        };
        return { ok: true, state: currentState };
      },
      async getBookmarkTree(profileId?: string) {
        treeCalls.push(profileId);
        return {
          ok: true,
          state: currentState,
          data: profileId === "prof-iso" ? isolatedTree : sharedTree,
        };
      },
      async syncNow() {
        return { ok: true, state: currentState };
      },
      async profileStatus(profileId: string) {
        return {
          ok: true,
          state: currentState,
          process: { profileId, status: "stopped", generation: null, pid: null, readyMs: null },
        };
      },
      onSyncStatusChanged(listener: (event: unknown) => void) {
        syncListeners.add(listener);
        return () => { syncListeners.delete(listener); };
      },
      onAuthStateChanged(listener: (state: unknown) => void) {
        authListeners.add(listener);
        return () => { authListeners.delete(listener); };
      },
      onOpenAccount() {
        return () => {};
      },
    };
  });

  await page.goto(server.url);
  await page.getByRole("button", { name: "书签云同步" }).click();
  await expect(page.locator(".tree")).toContainText("SDK 云端书签");
  await expect(page.locator(".tree")).toContainText("归档文件夹");
  await expect(page.locator(".tree")).toContainText("嵌套子书签");

  // 1. Push onSyncStatusChanged with awaitingInitialChoice -> opens conflict modal & updates sync bar
  await page.evaluate(() => {
    (window as unknown as { __emitSyncStatus: (e: unknown) => void }).__emitSyncStatus({
      scopeId: "00000000-0000-0000-0000-000000000000",
      awaitingInitialChoice: true,
      state: {
        phase: "offline_pending",
        pending: 5,
        lastSuccessMs: null,
        awaitingInitialChoice: true,
      },
    });
  });

  const modal = page.getByRole("dialog", { name: "首次登录书签冲突处理" });
  await expect(modal).toBeVisible();
  await expect(page.locator(".sync-bar")).toContainText("离线待同步");
  await expect(page.locator(".sync-bar")).toContainText("5 项待上传");

  // 2. Choose "merge" -> invokes resolveInitialBookmarks("merge") & refreshes real tree
  await modal.getByRole("button", { name: "合并到账号书签" }).click();
  await expect(modal).toHaveCount(0);
  await expect(page.locator(".tree")).toContainText("SDK 云端书签");
  await expect(page.locator(".tree")).toContainText("本地合并书签");

  // 3. Switch to isolated profile bookmark space -> invokes getBookmarkTree("prof-iso")
  await page.getByLabel("切换书签空间").selectOption("prof-iso");
  await expect(page.locator(".tree")).toContainText("独立环境专属书签");
  await page.getByLabel("切换书签空间").selectOption("account_shared");
  await expect(page.locator(".tree")).toContainText("SDK 云端书签");

  // 4. Push syncing -> synced transitions via onSyncStatusChanged
  await page.evaluate(() => {
    (window as unknown as { __emitSyncStatus: (e: unknown) => void }).__emitSyncStatus({
      scopeId: "00000000-0000-0000-0000-000000000000",
      state: { phase: "syncing", pending: 1, lastSuccessMs: null },
    });
  });
  await expect(page.locator(".sync-bar")).toContainText("同步中");
  await expect(page.locator(".sync-bar").getByRole("button", { name: "同步中…" })).toBeDisabled();

  await page.evaluate(() => {
    (window as unknown as { __emitSyncStatus: (e: unknown) => void }).__emitSyncStatus({
      scopeId: "00000000-0000-0000-0000-000000000000",
      state: { phase: "synced", pending: 0, lastSuccessMs: Date.UTC(2026, 11, 4, 10, 5, 0) },
    });
  });
  await expect(page.locator(".sync-bar")).toContainText("已同步");

  // 5. Trigger initial choice again and choose "overwrite" -> invokes resolveInitialBookmarks("overwrite")
  await page.evaluate(() => {
    (window as unknown as { __emitSyncStatus: (e: unknown) => void }).__emitSyncStatus({
      scopeId: "00000000-0000-0000-0000-000000000000",
      awaitingInitialChoice: true,
      state: { phase: "offline_pending", pending: 2, lastSuccessMs: null, awaitingInitialChoice: true },
    });
  });
  await expect(modal).toBeVisible();
  await modal.getByRole("button", { name: "以云端覆盖本地" }).click();
  await expect(modal).toHaveCount(0);
  await expect(page.locator(".tree")).toContainText("SDK 云端书签");
  await expect(page.locator(".tree")).not.toContainText("本地合并书签");

  // 6. Push onAuthStateChanged("revoked") -> navigates to Account, shows revocation error, clears tree
  await page.evaluate(() => {
    (window as unknown as { __emitAuthState: (s: unknown) => void }).__emitAuthState({
      account: null,
      authStatus: "revoked",
    });
  });
  await expect(page.getByRole("heading", { name: "登录 Vexel" })).toBeVisible();
  await expect(page.getByRole("alert")).toContainText("当前设备会话已被吊销，请重新登录。");
  await page.getByRole("button", { name: "书签云同步" }).click();
  await expect(page.getByRole("heading", { name: "登录后查看云端书签" })).toBeVisible();

  const resolveCalls = await page.evaluate(
    () => (window as unknown as { __resolveCalls: Array<{ choice: string }> }).__resolveCalls
  );
  expect(resolveCalls.map(c => c.choice)).toEqual(["merge", "overwrite"]);
  const treeCalls = await page.evaluate(
    () => (window as unknown as { __treeCalls: Array<string | undefined> }).__treeCalls
  );
  expect(treeCalls).toContain("prof-iso");
  expect(cspErrors).toEqual([]);
});
