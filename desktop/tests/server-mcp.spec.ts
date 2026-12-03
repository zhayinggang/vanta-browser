import { test, expect, _electron as electron } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer } from "node:https";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

test("server switching and MCP grants through the production Electron window", async () => {
  test.setTimeout(65_000);
  const root = await mkdtemp(join(process.platform === "darwin" ? "/tmp" : tmpdir(), "vt-shell-"));
  const desktop = resolve(__dirname, "..");
  const env = { ...process.env, VANTA_IPC_DIR: join(root, "ipc"), VANTA_API_CA_CERT: join(root, "ca.pem") };
  delete env.VANTA_API_BASE_URL;
  delete env.VANTA_API_ORIGIN;
  try {
    execFileSync("python3", ["-B", "-c",
      "import sys; from pathlib import Path; sys.path.insert(0, sys.argv[1]); from bookmark_bridge import fixture_certificate; fixture_certificate(Path(sys.argv[2]))",
      resolve(desktop, "../chromium-patches/tests"), root]);
    const server = createServer({ minVersion: "TLSv1.3",
      cert: await readFile(join(root, "leaf.pem")), key: await readFile(join(root, "leaf.key")),
    }, (_req, res) => res.end(JSON.stringify({ status: "ok" })));
    await new Promise<void>(done => server.listen(0, "127.0.0.1", done));
    try {
      const origin = `https://127.0.0.1:${(server.address() as AddressInfo).port}`;
      const app = await electron.launch({ args: [`--user-data-dir=${join(root, "renderer")}`, desktop], env });
      try {
        const page = await app.firstWindow();
        const settings = page.getByRole("button", { name: "设置与诊断" });
        const profiles = page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: /^指纹环境/ });
        const profileId = page.locator(".profile-row-wrap .env-sub");
        const localId = await profileId.innerText();
        expect(localId).toMatch(/^[0-9a-f-]{36}$/);
        await page.getByRole("button", { name: "账号与安全" }).click();
        await expect(page.getByText("当前仅在本机使用。")).toBeVisible();
        const address = page.getByLabel("服务器地址");
        await address.fill("http://bad.example");
        await page.getByRole("button", { name: "测试连接" }).click();
        await expect(page.getByRole("alert")).toContainText("HTTPS");
        await address.fill(origin);
        await page.getByRole("button", { name: "测试连接" }).click();
        await expect(page.getByText("HTTPS 连接测试通过。")).toBeVisible();
        await page.getByRole("button", { name: "保存并连接" }).click();
        await expect(page.getByText(`当前服务器 ${origin}`)).toBeVisible();
        await expect(page.getByRole("heading", { name: "登录 Vanta" })).toBeVisible();
        await profiles.click();
        expect(await profileId.innerText()).not.toBe(localId);
        await settings.click();
        await expect(page.getByRole("button", { name: "生成授权配置" })).toBeDisabled();
        await page.getByLabel("本地默认隔离环境").check();
        await page.getByRole("button", { name: "生成授权配置" }).click();
        const output = page.getByLabel("AI 客户端配置（含本次授权密钥）");
        await expect(output).toBeVisible();
        const config = JSON.parse(await output.inputValue()).mcpServers.vanta;
        expect(config.args).toEqual(["mcp"]);
        expect(config.env.VANTA_MCP_TOKEN.length).toBe(64);
        await page.getByRole("button", { name: "撤销授权" }).click();
        await expect(output).toHaveCount(0);
        await expect(page.getByText("当前未授权。")).toBeVisible();
        await page.getByRole("button", { name: "仅本地使用" }).click();
        await expect(page.getByText("当前仅在本机使用。")).toBeVisible();
        await expect(page.getByRole("heading", { name: "AI 工具授权（MCP）" })).toBeVisible();
        await profiles.click();
        await expect(profileId).toHaveText(localId);
      } finally { await app.close(); }
    } finally {
      await new Promise<void>(done => { server.close(() => done()); server.closeAllConnections(); });
    }
  } finally { await rm(root, { recursive: true, force: true }); }
});
