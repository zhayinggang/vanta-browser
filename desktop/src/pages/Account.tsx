import { useState } from "react";
import type { LoginInput, Snapshot } from "../ipc";
import { Login } from "./Login";

interface Props {
  state: Snapshot;
  busy: boolean;
  onLogin(input: LoginInput): Promise<boolean>;
  onOtp(target: string): Promise<boolean>;
  onLogout(clearLocalData: boolean): Promise<boolean>;
  onNotify(message: string): void;
}

export function Account({ state, busy, onLogin, onOtp, onLogout, onNotify }: Props) {
  const [clear, setClear] = useState(false);

  if (!state.account) {
    return <Login busy={busy} onLogin={onLogin} onOtp={onOtp} onNotify={onNotify} />;
  }

  const pendingCount = state.sync?.pending ?? 0;

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">账号与设备安全</h1>
          <p className="page-desc">
            自建 EdDSA 2h Access Token + 30d Refresh Token 轮换，经操作系统安全凭据库加密持久化。
          </p>
        </div>
      </div>

      <section className="card stack-md" aria-labelledby="account-title">
        <div className="row-between">
          <div className="stack-sm">
            <div className="actions-row">
              <h2 id="account-title" className="card-title">{state.account}</h2>
              <span className="badge ok">DPAPI / Keychain 已保护</span>
              {pendingCount > 0 && (
                <span className="badge warn">{pendingCount} 项待同步操作</span>
              )}
            </div>
            <label className="check-row">
              <input
                type="checkbox"
                checked={clear}
                onChange={e => setClear(e.target.checked)}
              />
              <span>清除本地账号书签和待同步操作</span>
            </label>
          </div>
          <div className="actions-row">
            <button
              type="button"
              className="btn btn-subtle"
              onClick={() => onNotify("改密与全设备吊销将在 T-206 / T-301 接线后启用。")}
            >
              修改密码
            </button>
            <button
              type="button"
              className="btn btn-danger"
              disabled={busy}
              onClick={async () => {
                if (await onLogout(clear)) setClear(false);
              }}
            >
              退出登录
            </button>
          </div>
        </div>

        {clear && pendingCount > 0 && (
          <div role="status" className="warn-banner">
            <span>
              退出时将清除本地账号书签缓存，并永久丢弃 {pendingCount} 项待同步操作（云端已同步数据不受影响）。
            </span>
          </div>
        )}
        {clear && pendingCount === 0 && (
          <div role="status" className="notice-banner">
            退出时将清除本地账号书签缓存，云端书签仍安全保留；下次登录需重新选择首次书签处理方式。
          </div>
        )}
        {!clear && pendingCount > 0 && (
          <div role="status" className="notice-banner">
            当前有 {pendingCount} 项待同步操作；未勾选清理时将保留本机离线队列，下次登录同一账号后继续上传。
          </div>
        )}
      </section>

      <section className="card card-flush">
        <div className="card-pad-head">
          <h2 className="card-title">已授权设备会话</h2>
          <span className="subtle-text">吊销后旧 JWT 立即失效</span>
        </div>
        <table className="data-table">
          <thead>
            <tr>
              <th>设备</th>
              <th>凭据加密方式</th>
              <th className="align-right">状态</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <td><strong>当前桌面客户端</strong></td>
              <td>操作系统安全凭据库（DPAPI / Keychain）</td>
              <td className="align-right"><span className="badge ok">当前会话</span></td>
            </tr>
          </tbody>
        </table>
      </section>
    </div>
  );
}
