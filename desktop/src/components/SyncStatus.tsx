import type { SyncState } from "../ipc";

const names = {
  synced: "已同步",
  syncing: "同步中",
  offline_pending: "离线待同步",
  failed: "同步异常",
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
  return (
    <section className="card sync-bar" aria-labelledby="sync-title">
      <div>
        <h2 id="sync-title" className="card-title">书签栏同步</h2>
        <p role="status" className="sync-line">
          <span aria-hidden="true" className={`dot ${state?.phase ?? ""}`} />
          <span>{state ? names[state.phase] : "等待同步状态"}</span>
          {state && state.pending > 0 && (
            <span className="muted"> · {state.pending} 项待上传</span>
          )}
        </p>
        {state?.lastSuccessMs != null && (
          <div className="subtle-text">
            最近同步于 {new Date(state.lastSuccessMs).toLocaleString("zh-CN")}
          </div>
        )}
      </div>
      <button
        type="button"
        className="btn btn-subtle btn-sm"
        disabled={busy || state?.phase === "syncing"}
        onClick={onSync}
      >
        {state?.phase === "failed" ? "重试同步" : "立即同步"}
      </button>
    </section>
  );
}
