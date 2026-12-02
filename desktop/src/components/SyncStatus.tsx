import type { SyncState } from "../ipc";

const names = {
  synced: "已同步",
  syncing: "同步中",
  offline_pending: "离线待同步",
  failed: "同步异常",
} as const;

const badgeClasses = {
  synced: "ok",
  syncing: "accent",
  offline_pending: "warn",
  failed: "danger",
} as const;

const descriptions = {
  synced: "本地与云端书签树已保持一致。",
  syncing: "正在提交本地变更并拉取云端增量…",
  offline_pending: "当前处于离线或弱网状态，本地变更已落盘等待恢复后补传。",
  failed: "最近一次同步未完成，本地待上传操作已安全保留，可点击重试。",
} as const;

export function SyncStatus({
  state,
  busy,
  onSync,
}: {
  state: SyncState | null;
  busy: boolean;
  onSync(): void;
}) {
  const phase = state?.phase;
  const buttonText =
    phase === "syncing"
      ? "同步中…"
      : phase === "failed"
        ? "重试同步"
        : "立即同步";

  return (
    <section className="card sync-bar" aria-labelledby="sync-title">
      <div className="stack-sm">
        <div className="actions-row">
          <h2 id="sync-title" className="card-title">书签栏同步</h2>
          {phase && (
            <span className={`badge ${badgeClasses[phase]}`}>{names[phase]}</span>
          )}
        </div>
        <p role="status" className="sync-line">
          <span aria-hidden="true" className={`dot ${phase ?? ""}`} />
          <span>{phase ? names[phase] : "等待同步状态"}</span>
          {state && state.pending > 0 ? (
            <span className="muted"> · {state.pending} 项待上传</span>
          ) : phase === "synced" ? (
            <span className="muted"> · 队列已清空</span>
          ) : null}
        </p>
        {phase && <div className="subtle-text">{descriptions[phase]}</div>}
        <div className="subtle-text">
          {state?.lastSuccessMs != null
            ? `最近同步于 ${new Date(state.lastSuccessMs).toLocaleString("zh-CN")}`
            : "尚未完成首次同步"}
        </div>
      </div>
      <button
        type="button"
        className={`btn btn-sm ${phase === "failed" ? "btn-primary" : "btn-subtle"}`}
        disabled={busy || phase === "syncing"}
        onClick={onSync}
      >
        {buttonText}
      </button>
    </section>
  );
}
