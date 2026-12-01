import type { Snapshot } from "../ipc";
import { SyncStatus } from "../components/SyncStatus";

interface Props { state: Snapshot; busy: boolean; onLogin(): void; onSync(): void; onRefresh(): void }
export function Profiles({ state, busy, onLogin, onSync, onRefresh }: Props) {
  if (!state.account) return <section className="panel empty">
    <h2>登录后查看环境</h2><p className="muted">环境配置和书签栏跟随你的账号。</p>
    <button className="primary" onClick={onLogin}>前往登录</button></section>;
  return <>
    <section className="panel" aria-labelledby="profiles-title">
      <div className="section-header"><h2 id="profiles-title">我的环境 <span className="count">{state.profiles.length}</span></h2>
        <button className="secondary" disabled={busy} onClick={onRefresh}>刷新列表</button></div>
      {state.profiles.length ? <ul className="profiles">{state.profiles.map(p =>
        <li key={p.id}><strong>{p.name}</strong><span className="muted">{p.bookmarkMode === "account_shared" ? "跟随账号书签栏" : "独立书签栏"}</span></li>
      )}</ul> : <p className="muted">此账号还没有浏览器环境。</p>}
    </section>
    <SyncStatus state={state.sync} busy={busy} onSync={onSync} />
  </>;
}
