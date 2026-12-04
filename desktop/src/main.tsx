import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { selectStorage } from "./storage";
import "./styles.css";

function DesktopRoot() {
  const [ready, setReady] = useState(!window.vanta?.getDesktopSettings);
  const [failed, setFailed] = useState(false);
  const [attempt, retry] = useState(0);
  useEffect(() => {
    if (!window.vanta?.getDesktopSettings) return;
    let active = true;
    void window.vanta.getDesktopSettings().then(reply => {
      if (!active) return;
      if (!reply.ok) { setFailed(true); return; }
      selectStorage(reply.settings.storageKey);
      setReady(true);
    }).catch(() => { if (active) setFailed(true); });
    return () => { active = false; };
  }, [attempt]);
  if (ready) return <App />;
  return <main className="main"><section className="card stack-md">
    <p role="status">{failed ? "无法读取本地连接设置。" : "正在连接 Vexel…"}</p>
    {failed && <button className="btn btn-primary" onClick={() => { setFailed(false); retry(n => n + 1); }}>重新连接</button>}
  </section></main>;
}
createRoot(document.getElementById("root")!).render(<DesktopRoot />);
