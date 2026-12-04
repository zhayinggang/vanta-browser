import { useState } from "react";
import type { ProfileProcess, ProfileSummary, Snapshot } from "../ipc";
import type { ProfileLocalMeta } from "../profileMeta";
import { SyncStatus } from "../components/SyncStatus";

interface Props {
  state: Snapshot;
  profiles: ProfileSummary[];
  localProfileIds: Set<string>;
  profileMeta: Record<string, ProfileLocalMeta>;
  processes: Record<string, ProfileProcess>;
  pendingIds: Record<string, "starting" | "stopping">;
  profileErrors: Record<string, string>;
  busy: boolean;
  bookmarkChoicePending: boolean;
  onOpenBookmarkChoice(): void;
  onLogin(): void;
  onSync(): void;
  onRefresh(): void;
  onCreate(): void;
  onEdit(profile: ProfileSummary): void;
  onDelete(profile: ProfileSummary): Promise<boolean>;
  onStart(profile: ProfileSummary): void;
  onStop(profile: ProfileSummary): void;
}

const syncLabels = {
  synced: "已同步",
  syncing: "同步中",
  offline_pending: "离线待同步",
  failed: "同步异常",
} as const;

export function Profiles({
  state,
  profiles,
  localProfileIds,
  profileMeta,
  processes,
  pendingIds,
  profileErrors,
  busy,
  bookmarkChoicePending,
  onOpenBookmarkChoice,
  onLogin,
  onSync,
  onRefresh,
  onCreate,
  onEdit,
  onDelete,
  onStart,
  onStop,
}: Props) {
  const [filter, setFilter] = useState<"all" | "running" | "account_shared" | "profile_isolated">("all");
  const [query, setQuery] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<ProfileSummary | null>(null);

  const normalized = query.trim().toLowerCase();
  const runningCount = profiles.filter(p => processes[p.id]?.status === "running").length;
  const sharedCount = profiles.filter(p => p.bookmarkMode === "account_shared").length;
  const isolatedCount = profiles.length - sharedCount;

  const visible = profiles.filter(p => {
    const isRunning = processes[p.id]?.status === "running";
    if (filter === "running" && !isRunning) return false;
    if (filter === "account_shared" && p.bookmarkMode !== "account_shared") return false;
    if (filter === "profile_isolated" && p.bookmarkMode !== "profile_isolated") return false;
    return !normalized || p.name.toLowerCase().includes(normalized) || p.id.toLowerCase().includes(normalized);
  });

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">指纹环境</h1>
          <p className="page-desc">
            每个环境以独立进程组与私有 user-data-dir 启动，离线状态下也可直接拉起本地隔离浏览器。
          </p>
        </div>
        <div className="actions-row">
          {!state.account && (
            <button type="button" className="btn btn-subtle" onClick={onLogin}>
              登录云账号
            </button>
          )}
          <button type="button" className="btn btn-subtle" disabled={busy} onClick={onRefresh}>
            刷新状态
          </button>
          <button type="button" className="btn btn-primary" onClick={onCreate}>
            + 新建环境
          </button>
        </div>
      </div>

      <div className="stats-row">
        <div className="stat-card">
          <span className="stat-label">运行中实例</span>
          <span className="stat-val">{runningCount}</span>
          <span className="stat-sub">共 {profiles.length} 个独立环境</span>
        </div>
        <div className="stat-card">
          <span className="stat-label">书签云同步</span>
          <span className="stat-val stat-val-sm">
            <span aria-hidden="true" className={`dot ${state.sync?.phase ?? ""}`} />
            <span>{state.sync ? syncLabels[state.sync.phase] : state.account ? "等待状态" : "本地离线模式"}</span>
          </span>
          <span className="stat-sub">
            {state.sync && state.sync.pending > 0 ? `${state.sync.pending} 项待上传` : "实时增量收敛"}
          </span>
        </div>
        <div className="stat-card">
          <span className="stat-label">隔离模式</span>
          <span className="stat-val stat-val-sm">独立目录</span>
          <span className="stat-sub">Cookie / Storage 零共享</span>
        </div>
        <div className="stat-card">
          <span className="stat-label">安全凭据库</span>
          <span className="stat-val stat-val-sm">已保护</span>
          <span className="stat-sub">DPAPI / Keychain · 私有 IPC</span>
        </div>
      </div>

      {state.account && bookmarkChoicePending && (
        <div role="status" className="warn-banner">
          <span>待确认首次登录书签处理方式：当前仍保留本地书签树，尚未替换。</span>
          <button type="button" className="btn btn-subtle btn-sm" onClick={onOpenBookmarkChoice}>
            立即选择
          </button>
        </div>
      )}

      {state.account && <SyncStatus state={state.sync} busy={busy} onSync={onSync} />}

      <div className="toolbar">
        <div className="filter-pills" role="group" aria-label="筛选环境">
          <button
            type="button"
            className={`filter-pill ${filter === "all" ? "active" : ""}`}
            onClick={() => setFilter("all")}
          >
            全部环境 ({profiles.length})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === "running" ? "active" : ""}`}
            onClick={() => setFilter("running")}
          >
            运行中 ({runningCount})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === "account_shared" ? "active" : ""}`}
            onClick={() => setFilter("account_shared")}
          >
            账号共享书签 ({sharedCount})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === "profile_isolated" ? "active" : ""}`}
            onClick={() => setFilter("profile_isolated")}
          >
            独立书签 ({isolatedCount})
          </button>
        </div>
        <input
          className="input search-input"
          placeholder="搜索环境名称或 UUID..."
          aria-label="搜索环境"
          value={query}
          onChange={e => setQuery(e.target.value)}
        />
      </div>

      <section className="profile-list" aria-labelledby="profiles-title">
        <div className="profile-row profile-row-head">
          <span id="profiles-title">环境名称与进程状态</span>
          <span>网络与书签作用域</span>
          <span className="align-right">操作</span>
        </div>
        {visible.length ? (
          visible.map(p => {
            const proc = processes[p.id];
            const isRunning = proc?.status === "running";
            const action = pendingIds[p.id];
            const meta = profileMeta[p.id];
            const rowErr = profileErrors[p.id];
            const isLocal = localProfileIds.has(p.id);
            const canDelete = isLocal || (Boolean(state.account) && Boolean(window.vanta?.deleteProfile));
            const proxyText =
              meta && meta.proxyProto !== "direct" && meta.proxyHost
                ? `${meta.proxyProto.toUpperCase()} ${meta.proxyHost}:${meta.proxyPort}`
                : "直连";

            return (
              <div key={p.id} className="profile-row-wrap">
                <div className="profile-row">
                  <div className="env-cell">
                    <div className="region-box" aria-hidden="true">
                      {p.name.slice(0, 2).toUpperCase()}
                    </div>
                    <div className="user-meta">
                      <div className="env-name">{p.name}</div>
                      <div className="env-sub mono">
                        {isRunning
                          ? `运行中 · PID ${proc.pid ?? "-"}${proc.readyMs != null ? ` · 冷启动 ${proc.readyMs} ms` : ""}`
                          : meta
                            ? `${meta.timezone} · ${proxyText}`
                            : p.id}
                      </div>
                    </div>
                  </div>
                  <div className="actions-row">
                    <span className={`badge ${isRunning ? "ok" : ""}`}>
                      {isRunning ? "运行中" : "已停止"}
                    </span>
                    <span className={`badge ${p.bookmarkMode === "account_shared" ? "accent" : ""}`}>
                      {p.bookmarkMode === "account_shared" ? "账号共享" : "独立书签"}
                    </span>
                    {meta && meta.proxyProto !== "direct" && (
                      <span className="badge">{meta.proxyProto.toUpperCase()}</span>
                    )}
                  </div>
                  <div className="row-end">
                    <button
                      type="button"
                      className={`btn btn-sm ${isRunning ? "btn-subtle" : "btn-primary"}`}
                      disabled={!!action}
                      onClick={() => (isRunning ? onStop(p) : onStart(p))}
                    >
                      {action === "starting"
                        ? "启动中…"
                        : action === "stopping"
                          ? "停止中…"
                          : isRunning
                            ? "停止"
                            : "启动"}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      onClick={() => onEdit(p)}
                    >
                      配置
                    </button>
                    {canDelete && (
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        disabled={isRunning || !!action || busy}
                        title={isRunning ? "请先停止运行中的环境" : isLocal ? "删除本地环境" : "删除云端环境"}
                        onClick={() => setConfirmDelete(p)}
                      >
                        删除
                      </button>
                    )}
                  </div>
                </div>
                {rowErr && (
                  <div role="alert" className="row-error">
                    <span>启动或控制失败：{rowErr}</span>
                    <button
                      type="button"
                      className="btn btn-subtle btn-sm"
                      disabled={!!action}
                      onClick={() => (isRunning ? onStop(p) : onStart(p))}
                    >
                      {isRunning ? "重试停止" : "重试启动"}
                    </button>
                  </div>
                )}
              </div>
            );
          })
        ) : (
          <div className="empty-state">
            <span>{profiles.length ? "没有匹配的浏览器环境。" : "还没有浏览器环境，点击右上角「新建环境」。"}</span>
          </div>
        )}
      </section>

      {confirmDelete && (
        <div className="modal-backdrop" role="presentation">
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="delete-profile-title"
            className="modal-dialog"
          >
            <div className="modal-head">
              <h2 id="delete-profile-title" className="card-title">
                {localProfileIds.has(confirmDelete.id) ? "确认删除本地环境" : "确认删除云端环境"}
              </h2>
            </div>
            <div className="modal-body">
              <p className="subtle-text">
                确定删除{localProfileIds.has(confirmDelete.id) ? "本地" : "云端"}环境「<strong>{confirmDelete.name}</strong>」吗？将同时清除该环境保存在本地凭据库的运行时指纹与代理配置。
              </p>
            </div>
            <div className="modal-foot">
              <button
                type="button"
                className="btn btn-subtle btn-sm"
                onClick={() => setConfirmDelete(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="btn btn-danger btn-sm"
                disabled={busy}
                onClick={async () => {
                  const target = confirmDelete;
                  const ok = await onDelete(target);
                  if (ok) setConfirmDelete(null);
                }}
              >
                确认删除
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
