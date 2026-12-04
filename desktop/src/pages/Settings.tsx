import { useState } from "react";
import type { ProfileSummary } from "../ipc";
import { DesktopConnections } from "../components/DesktopConnections";

interface Props {
  profiles: ProfileSummary[];
  account: string | null;
  theme: "system" | "light" | "dark";
  onThemeChange(theme: "system" | "light" | "dark"): void;
  onNotify(message: string): void;
}

interface DiagnosticsResult {
  pathSummary: string;
  includedReports: number;
  filteredReports: number;
}

export function Settings({ theme, onThemeChange, onNotify, profiles, account }: Props) {
  const [exporting, setExporting] = useState(false);
  const [diagResult, setDiagResult] = useState<DiagnosticsResult | null>(null);
  const [diagError, setDiagError] = useState("");

  async function handleExportDiagnostics() {
    if (!window.vanta?.exportDiagnostics) {
      onNotify("本地守护进程未连接，无法导出诊断包。");
      return;
    }
    setExporting(true);
    setDiagError("");
    try {
      const reply = await window.vanta.exportDiagnostics();
      if (!reply.ok) {
        const msg =
          reply.error === "unauthorized"
            ? "会话已变更，请重新登录后再导出诊断包。"
            : reply.error === "stale_workspace"
              ? "工作区已切换，请刷新页面后重试。"
              : "导出脱敏诊断包失败，请检查本地守护进程状态。";
        setDiagError(msg);
        return;
      }
      setDiagResult(reply.diagnostics);
      onNotify(
        `已导出脱敏诊断包：${reply.diagnostics.pathSummary}（汇总 ${reply.diagnostics.includedReports} 份，滤除 ${reply.diagnostics.filteredReports} 份）`
      );
    } catch {
      setDiagError("本地守护进程连接异常，诊断包导出未完成。");
    } finally {
      setExporting(false);
    }
  }

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">应用设置与内核诊断</h1>
          <p className="page-desc">
            定制 Chromium 内核版本、脱敏 Crashpad 导出、外观主题与 V1.1 / V2.0 演进边界。
          </p>
        </div>
      </div>

      {window.vanta?.getDesktopSettings && (
        <DesktopConnections key={account} profiles={profiles} account={account} />
      )}

      <div className="grid-2">
        <section className="card stack-md">
          <div className="card-head">
            <h2 className="card-title">外观主题</h2>
          </div>
          <div className="segmented" role="group" aria-label="外观主题">
            {(
              [
                ["system", "跟随系统"],
                ["light", "浅色"],
                ["dark", "深色"],
              ] as const
            ).map(([val, label]) => (
              <button
                key={val}
                type="button"
                className="seg-btn"
                aria-pressed={theme === val}
                onClick={() => onThemeChange(val)}
              >
                {label}
              </button>
            ))}
          </div>
        </section>

        <section className="card stack-md">
          <div className="card-head">
            <h2 className="card-title">定制 Chromium 内核</h2>
            <span className="badge ok">三层 Patch 队列</span>
          </div>
          <p className="subtle-text">
            季度平滑跟进 Chromium 稳定版，支持差分灰度更新与回退；诊断导出自动过滤站点 URL、代理密码与认证凭据。
          </p>
          <div className="actions-row">
            <button
              type="button"
              className="btn btn-subtle btn-sm"
              onClick={() => onNotify("差分更新校验将在 T-407 接入。")}
            >
              检查更新
            </button>
            <button
              type="button"
              className="btn btn-subtle btn-sm"
              disabled={exporting}
              onClick={() => void handleExportDiagnostics()}
            >
              {exporting ? "导出中…" : "导出脱敏诊断包"}
            </button>
          </div>
          {diagError && (
            <div role="alert" className="error-banner">
              <span>{diagError}</span>
            </div>
          )}
          {diagResult && (
            <div role="status" className="notice-banner">
              已生成 <span className="mono">{diagResult.pathSummary}</span>（纳入{" "}
              {diagResult.includedReports} 份报告，滤除 {diagResult.filteredReports} 份无效/受限文件）
            </div>
          )}
        </section>

        <section className="card field-full stack-md">
          <div className="card-head">
            <h2 className="card-title">后续演进能力预留 (V1.1 / V2.0)</h2>
            <span className="badge accent">架构边界已预留</span>
          </div>
          <div className="grid-3">
            <div className="card-subtle">
              <strong>团队协作与角色权限</strong>
              <div className="subtle-text">子账号、管理员/运营员角色及环境分享</div>
            </div>
            <div className="card-subtle">
              <strong>端到端加密 Cookie / 密码库</strong>
              <div className="subtle-text">基于书签同步引擎扩展环境级 E2EE 同步</div>
            </div>
            <div className="card-subtle">
              <strong>本地 RPA / CDP 开放 API</strong>
              <div className="subtle-text">兼容 Playwright / Puppeteer 批量自动化</div>
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
