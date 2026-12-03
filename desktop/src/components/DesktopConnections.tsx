import { useEffect, useState } from "react";
import type { DesktopSettings, McpAccess, SettingsReply } from "../../electron/contracts";
import { messages, type ProfileSummary } from "../ipc";

interface Props { profiles?: ProfileSummary[]; account?: string | null }
export function DesktopConnections({ profiles, account }: Props) {
  const [settings, setSettings] = useState<DesktopSettings>();
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState("");
  const [problem, setProblem] = useState("");
  const [selection, setSelection] = useState<string[]>([]);
  const [access, setAccess] = useState<McpAccess>("read");
  const [config, setConfig] = useState("");
  const [cloud, setCloud] = useState<ProfileSummary[]>([]);
  const api = window.vanta!;
  const canShare = profiles !== undefined;

  useEffect(() => {
    let active = true;
    setCloud([]);
    setConfig("");
    setSelection([]);
    setSettings(undefined);
    void api.getDesktopSettings().then(reply => {
      if (!active) return;
      if (!reply.ok) { setProblem(messages[reply.error]); return; }
      setSettings(reply.settings);
      setAddress(reply.settings.origin ?? "");
      setSelection(reply.settings.profileIds);
      setAccess(reply.settings.access ?? "read");
    }).catch(() => { if (active) setProblem(messages.unavailable); });
    if (account && canShare) void api.listProfiles().then(reply => {
      if (active && reply.ok && reply.state.account === account) setCloud(reply.data);
    }).catch(() => {});
    return () => { active = false; };
  }, [api, account, canShare]);

  const available = [...new Map([...(profiles ?? []), ...cloud].map(p => [p.id, p])).values()];
  async function perform(call: () => Promise<SettingsReply>, message: string) {
    if (busy || !settings) return;
    setBusy(true);
    setProblem("");
    setStatus("");
    try {
      const reply = await call();
      if (!reply.ok) {
        setProblem(reply.error === "invalid_argument" ? "请检查 HTTPS 地址或所选环境。" : messages[reply.error]);
        return;
      }
      if (reply.settings.workspace !== settings.workspace) {
        setStatus("正在载入服务器工作区…");
        return;
      }
      setSettings(reply.settings);
      setStatus(message);
      if (reply.mcpConfig) setConfig(JSON.stringify(reply.mcpConfig, null, 2));
      if (!reply.settings.access) setConfig("");
    } catch {
      setProblem(messages.unavailable);
    } finally { setBusy(false); }
  }

  function authorize(level: McpAccess | null) {
    if (!settings) return;
    const shared = level ? available.filter(p => selection.includes(p.id)).map(({ id, name }) => ({ id, name })) : [];
    void perform(() => api.setMcpAccess({ access: level, profiles: shared, authGeneration: settings.authGeneration }),
      level ? "授权已生成，请将配置添加到本机 AI 客户端。" : "MCP 授权已撤销。");
  }

  return <div className="stack-md">
    <section className="card stack-md" aria-labelledby="server-title">
      <h2 className="card-title" id="server-title">服务器连接</h2>
      <p className="subtle-text">{settings ? (settings.origin ? `当前服务器 ${settings.origin}` : "当前仅在本机使用。") : "正在读取连接设置…"}</p>
      <div className="field"><label htmlFor="server-origin">服务器地址</label>
        <input className="input" id="server-origin" type="url" placeholder="https://vanta.example.com"
          autoCapitalize="none" spellCheck={false} value={address} onChange={e => { setAddress(e.target.value); setProblem(""); setStatus(""); }} />
      </div>
      <p className="subtle-text">切换会关闭当前浏览器环境。待上传书签在切回原服务器后继续同步。</p>
      <div className="actions-row">
        <button className="btn btn-subtle" disabled={busy || !settings || !address.trim()}
          onClick={() => void perform(() => api.testServer(address), "HTTPS 连接测试通过。")}>测试连接</button>
        <button className="btn btn-primary" disabled={busy || !settings || !address.trim()}
          onClick={() => void perform(() => api.setServer(address), "服务器地址已保存。")}>保存并连接</button>
        {settings?.origin && <button className="btn btn-ghost" disabled={busy}
          onClick={() => void perform(() => api.setServer(null), "已切换到本地模式。")}>仅本地使用</button>}
      </div>
    </section>
    {profiles && <section className="card stack-md" aria-labelledby="mcp-title">
      <h2 className="card-title" id="mcp-title">AI 工具授权（MCP）</h2>
      <p className="subtle-text">{settings?.access ? `已授权 ${settings.profileIds.length} 个环境（${settings.access === "read" ? "只读" : "可操作"}）。` : "当前未授权。"}</p>
      <fieldset className="stack-sm"><legend>共享给 AI 的环境</legend>
        {available.map(p => <label className="check-row" key={p.id}>
          <input type="checkbox" checked={selection.includes(p.id)} onChange={e => {
            setSelection(ids => e.target.checked ? [...ids, p.id] : ids.filter(id => id !== p.id));
          }} />{p.name}
        </label>)}
      </fieldset>
      <div className="field"><label htmlFor="mcp-access">工具权限</label>
        <select id="mcp-access" className="input" value={access} onChange={e => setAccess(e.target.value as McpAccess)}>
          <option value="read">只读 · 环境列表、运行和同步状态</option>
          <option value="control">可操作 · 另含启停环境和立即同步</option>
        </select>
      </div>
      <div className="actions-row">
        <button className="btn btn-primary" disabled={busy || !settings || !available.some(p => selection.includes(p.id))}
          onClick={() => authorize(access)}>生成授权配置</button>
        {settings?.access && <button className="btn btn-subtle" disabled={busy} onClick={() => authorize(null)}>撤销授权</button>}
      </div>
      {config && <div className="field"><label htmlFor="mcp-config">AI 客户端配置（含本次授权密钥）</label>
        <textarea id="mcp-config" className="input" rows={9} readOnly value={config} onFocus={e => e.target.select()} />
        <button className="btn btn-subtle" onClick={async () => {
          try { await navigator.clipboard.writeText(config); setStatus("配置已复制。"); }
          catch { setStatus("请选择配置文本并复制。"); }
        }}>复制配置</button>
      </div>}
    </section>}
    {busy && <p role="status">正在处理…</p>}
    {status && <p role="status">{status}</p>}
    {problem && <p role="alert" className="error-banner">{problem}</p>}
  </div>;
}
