import { useState } from "react";
import type { Snapshot } from "../ipc";
import { SyncStatus } from "../components/SyncStatus";

interface Props {
  state: Snapshot;
  busy: boolean;
  onSync(): void;
  onLogin(): void;
  onNotify(message: string): void;
}

export function Bookmarks({ state, busy, onSync, onLogin, onNotify }: Props) {
  const [space, setSpace] = useState("account_shared");

  if (!state.account) {
    return (
      <div className="page-stack">
        <div className="page-head">
          <div>
            <h1 className="page-title">书签云同步</h1>
            <p className="page-desc">双永久根树形结构，500ms 本地防抖，30 天快照恢复与 90 天墓碑归档。</p>
          </div>
        </div>
        <section className="card empty-state">
          <h2 className="card-title">登录后查看云端书签</h2>
          <p className="muted">登录自建账号后即可拉取书签树与历史恢复快照。</p>
          <button type="button" className="btn btn-primary" onClick={onLogin}>
            前往登录
          </button>
        </section>
      </div>
    );
  }

  const isolatedProfiles = state.profiles.filter(p => p.bookmarkMode === "profile_isolated");

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">书签云同步与历史恢复</h1>
          <p className="page-desc">
            双永久根（书签栏 / 其他书签），LexoRank 排序，500ms 防抖合批，跨设备 ≤ 2 秒收敛。
          </p>
        </div>
        <div className="actions-row">
          <select
            className="select"
            aria-label="切换书签空间"
            value={space}
            onChange={e => setSpace(e.target.value)}
          >
            <option value="account_shared">账号共享书签栏（默认）</option>
            {isolatedProfiles.map(p => (
              <option key={p.id} value={p.id}>
                独立空间 · {p.name}
              </option>
            ))}
          </select>
        </div>
      </div>

      <SyncStatus state={state.sync} busy={busy} onSync={onSync} />

      <div className="split-2">
        <section className="card">
          <div className="card-head">
            <h2 className="card-title">
              {space === "account_shared" ? "账号共享书签树" : `独立环境书签树 (${space})`}
            </h2>
            <span className="badge accent">双永久根</span>
          </div>
          <ul className="tree">
            <li className="tree-item root">
              <span>▾ 书签栏 (Bookmark Bar)</span>
              <span className="badge">永久根</span>
            </li>
            <li className="tree-item root">
              <span>▾ 其他书签 (Other Bookmarks)</span>
              <span className="badge">永久根</span>
            </li>
          </ul>
          <p className="subtle-text">
            完整书签树读取与编辑将在 Phase 2 (T-203) / Phase 3 (T-304) 接入 Rust Core SDK 本地投影。
          </p>
        </section>

        <section className="card stack-md">
          <div className="card-head">
            <h2 className="card-title">30 天版本快照与误删恢复</h2>
            <span className="badge">墓碑保留 90 天</span>
          </div>
          <p className="subtle-text">
            服务端保留近 30 天每次提交的后像快照，支持按版本重建误删子树并作为新事务提交；超过 90 天墓碑归档下界的旧游标将触发 410 换基。
          </p>
          <div>
            <button
              type="button"
              className="btn btn-subtle btn-sm"
              onClick={() => onNotify("30 天历史快照列表将在 T-107 接入。")}
            >
              查看历史快照
            </button>
          </div>
        </section>
      </div>
    </div>
  );
}
