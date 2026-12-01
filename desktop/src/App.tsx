import { useEffect, useRef, useState } from "react";
import { invoke, SessionError } from "./ipc";
import type { Snapshot } from "./ipc";
import { Login } from "./pages/Login";
import { Profiles } from "./pages/Profiles";

const signedOut: Snapshot = { account: null, profiles: [], sync: null };
export function App() {
  const [state, setState] = useState(signedOut);
  const [page, setPage] = useState<"account" | "profiles">("account");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [clear, setClear] = useState(false);
  const epoch = useRef(0);
  // Discard an older read if an explicit login/logout or a newer read has overtaken it.
  async function run(action: Parameters<typeof invoke>[0], openProfiles = false) {
    const request = ++epoch.current;
    setBusy(true); setError("");
    try {
      const result = await invoke(action);
      if (request !== epoch.current) return false;
      setState(result);
      if (result.account && openProfiles) setPage("profiles");
      return true;
    } catch (e) {
      if (request === epoch.current) {
        if (e instanceof SessionError) { setState(signedOut); setPage("account"); }
        setError(e instanceof Error ? e.message : "本地连接失败。");
      }
      return false;
    } finally { if (request === epoch.current) setBusy(false); }
  }
  useEffect(() => {
    void run(api => api.state(), true);
    return () => { epoch.current++; };
  }, []);
  return <div className="shell">
    <aside><div className="brand" lang="en">Vanta</div>
      <nav aria-label="主导航">
        <button aria-current={page === "profiles" ? "page" : undefined} onClick={() => setPage("profiles")}>环境列表</button>
        <button aria-current={page === "account" ? "page" : undefined} onClick={() => setPage("account")}>账号</button>
      </nav>
    </aside>
    <main><header><h1>{page === "profiles" ? "环境列表" : "账号"}</h1></header>
      {error && <div role="alert" className="error">{error}
        <button className="link" disabled={busy} onClick={() => run(api => api.state())}>重新连接</button></div>}
      {page === "profiles" ? <Profiles state={state} busy={busy} onLogin={() => setPage("account")}
        onRefresh={() => run(api => api.state())} onSync={() => run(api => api.syncNow())} />
        : state.account ? <section className="panel login"><h2>已登录账号</h2><p>{state.account}</p>
          <label className="check"><input type="checkbox" checked={clear} onChange={e => setClear(e.target.checked)} />
            清除本地账号书签和待同步操作</label>
          {clear && !!state.sync?.pending && <p role="status">将清除 {state.sync.pending} 项待同步操作。</p>}
          <button className="secondary" disabled={busy} onClick={async () => {
            if (await run(api => api.logout(clear))) setClear(false);
          }}>退出登录</button></section>
        : <Login busy={busy} onLogin={input => run(api => api.login(input), true)}
          onOtp={target => run(api => api.requestOtp(target))} />}
    </main>
  </div>;
}
