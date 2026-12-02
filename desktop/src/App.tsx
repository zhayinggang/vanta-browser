import { useEffect, useMemo, useRef, useState } from "react";
import { invoke, invokeProcess, SessionError, subscribeOpenAccount } from "./ipc";
import type { ProfileProcess, ProfileRuntimeInput, ProfileSummary, Snapshot } from "./ipc";
import { Account } from "./pages/Account";
import { Bookmarks } from "./pages/Bookmarks";
import { Extensions } from "./pages/Extensions";
import { ProfileEditor } from "./pages/ProfileEditor";
import { Profiles } from "./pages/Profiles";
import { Proxies } from "./pages/Proxies";
import { Settings } from "./pages/Settings";
import { Templates } from "./pages/Templates";

type Page =
  | "profiles"
  | "editor"
  | "templates"
  | "proxies"
  | "bookmarks"
  | "extensions"
  | "account"
  | "settings";

type Theme = "system" | "light" | "dark";

const LOCAL_PROFILES_KEY = "vanta.localProfiles.v1";
const signedOut: Snapshot = { account: null, profiles: [], sync: null };

const syncShortNames = {
  synced: "书签已同步",
  syncing: "书签同步中",
  offline_pending: "离线待同步",
  failed: "同步异常",
} as const;

function loadLocalProfiles(): ProfileSummary[] {
  try {
    const raw = window.localStorage.getItem(LOCAL_PROFILES_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed) && parsed.length > 0) return parsed;
    }
  } catch {
    // Ignore storage parse failure and fall back to a default local profile.
  }
  const initial: ProfileSummary[] = [
    {
      id: typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? crypto.randomUUID()
        : "11111111-1111-4111-8111-111111111111",
      name: "本地默认隔离环境",
      bookmarkMode: "account_shared",
    },
  ];
  try {
    window.localStorage.setItem(LOCAL_PROFILES_KEY, JSON.stringify(initial));
  } catch {
    // Ignore storage write failure.
  }
  return initial;
}

export function App() {
  const [state, setState] = useState<Snapshot>(signedOut);
  const [localProfiles, setLocalProfiles] = useState<ProfileSummary[]>(loadLocalProfiles);
  const [processes, setProcesses] = useState<Record<string, ProfileProcess>>({});
  const [pendingIds, setPendingIds] = useState<Record<string, "starting" | "stopping">>({});
  const [page, setPage] = useState<Page>("profiles");
  const [editing, setEditing] = useState<ProfileSummary | null>(null);
  const [theme, setTheme] = useState<Theme>("system");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [toast, setToast] = useState("");
  const epoch = useRef(0);
  const toastTimer = useRef<number | undefined>(undefined);

  const allProfiles = useMemo(() => {
    const map = new Map<string, ProfileSummary>();
    for (const p of state.profiles) map.set(p.id, p);
    for (const p of localProfiles) {
      if (!map.has(p.id)) map.set(p.id, p);
    }
    return Array.from(map.values());
  }, [state.profiles, localProfiles]);

  function notify(message: string) {
    setToast(message);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(""), 3000);
  }

  useEffect(() => {
    const root = document.documentElement;
    if (theme === "system") root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", theme);
  }, [theme]);

  useEffect(() => () => window.clearTimeout(toastTimer.current), []);

  useEffect(() => {
    return subscribeOpenAccount(() => setPage("account"));
  }, []);

  async function refreshStatuses(list: ProfileSummary[]) {
    if (!window.vanta?.profileStatus || list.length === 0) return;
    const entries = await Promise.all(
      list.map(async p => {
        try {
          const { process } = await invokeProcess(api => api.profileStatus(p.id));
          return [p.id, process] as const;
        } catch {
          return null;
        }
      })
    );
    setProcesses(prev => {
      const next = { ...prev };
      for (const item of entries) {
        if (item) next[item[0]] = item[1];
      }
      return next;
    });
  }

  // Discard an older read if an explicit login/logout or a newer read has overtaken it.
  async function run(action: Parameters<typeof invoke>[0], openProfiles = false) {
    const request = ++epoch.current;
    setBusy(true);
    setError("");
    try {
      const result = await invoke(action);
      if (request !== epoch.current) return false;
      setState(result);
      if (result.account && openProfiles) setPage("profiles");
      return true;
    } catch (e) {
      if (request === epoch.current) {
        if (e instanceof SessionError) {
          setState(signedOut);
          setPage("account");
        }
        setError(e instanceof Error ? e.message : "本地连接失败。");
      }
      return false;
    } finally {
      if (request === epoch.current) setBusy(false);
    }
  }

  useEffect(() => {
    void (async () => {
      await run(api => api.state(), true);
      await refreshStatuses(localProfiles);
    })();
    return () => {
      epoch.current++;
    };
  }, []);

  async function handleStartProfile(profile: ProfileSummary) {
    setPendingIds(prev => ({ ...prev, [profile.id]: "starting" }));
    setError("");
    try {
      const { state: nextState, process } = await invokeProcess(api => api.startProfile(profile.id));
      setState(nextState);
      setProcesses(prev => ({ ...prev, [profile.id]: process }));
      notify(
        `已启动「${profile.name}」${process.readyMs != null ? `（耗时 ${process.readyMs} ms）` : ""}`
      );
    } catch (e) {
      setError(e instanceof Error ? e.message : "启动浏览器失败。");
    } finally {
      setPendingIds(prev => {
        const next = { ...prev };
        delete next[profile.id];
        return next;
      });
    }
  }

  async function handleStopProfile(profile: ProfileSummary) {
    setPendingIds(prev => ({ ...prev, [profile.id]: "stopping" }));
    setError("");
    try {
      const { state: nextState, process } = await invokeProcess(api => api.stopProfile(profile.id));
      setState(nextState);
      setProcesses(prev => ({ ...prev, [profile.id]: process }));
      notify(`已停止「${profile.name}」并回收进程组`);
    } catch (e) {
      setError(e instanceof Error ? e.message : "停止浏览器失败。");
    } finally {
      setPendingIds(prev => {
        const next = { ...prev };
        delete next[profile.id];
        return next;
      });
    }
  }

  async function handleSaveProfile(profile: ProfileSummary, runtime: ProfileRuntimeInput) {
    const ok = await run(api => api.setProfileRuntime(profile.id, runtime));
    if (!ok) return false;
    setLocalProfiles(prev => {
      const exists = prev.some(p => p.id === profile.id);
      const next = exists ? prev.map(p => (p.id === profile.id ? profile : p)) : [profile, ...prev];
      try {
        window.localStorage.setItem(LOCAL_PROFILES_KEY, JSON.stringify(next));
      } catch {
        // Ignore storage errors.
      }
      return next;
    });
    setPage("profiles");
    notify(`环境「${profile.name}」内核运行时配置已写入凭据库，下次启动生效。`);
    return true;
  }

  function openEditor(profile: ProfileSummary | null) {
    setEditing(profile);
    setPage("editor");
  }

  function cycleTheme() {
    setTheme(prev => (prev === "dark" ? "light" : "dark"));
  }

  const initials = state.account ? state.account.slice(0, 2).toUpperCase() : "VT";

  return (
    <div className="shell">
      <aside className="sidebar">
        <div>
          <div className="brand-row">
            <div className="brand-mark">
              <div className="brand-icon" aria-hidden="true">V</div>
              <span className="brand-name" lang="en">Vanta</span>
            </div>
            <button
              type="button"
              className="theme-btn"
              onClick={cycleTheme}
              title="切换浅色或深色主题"
            >
              {theme === "dark" ? "浅色" : "深色"}
            </button>
          </div>

          <nav aria-label="主导航">
            <div className="nav-group">
              <div className="nav-label">环境与网络</div>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "profiles" ? "page" : undefined}
                onClick={() => setPage("profiles")}
              >
                <span>指纹环境</span>
                {allProfiles.length > 0 && (
                  <span className="nav-badge">{allProfiles.length}</span>
                )}
              </button>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "editor" ? "page" : undefined}
                onClick={() => openEditor(null)}
              >
                <span>新建 / 编辑环境</span>
              </button>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "templates" ? "page" : undefined}
                onClick={() => setPage("templates")}
              >
                <span>指纹模板库</span>
              </button>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "proxies" ? "page" : undefined}
                onClick={() => setPage("proxies")}
              >
                <span>代理池管理</span>
              </button>
            </div>

            <div className="nav-group">
              <div className="nav-label">同步与扩展</div>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "bookmarks" ? "page" : undefined}
                onClick={() => setPage("bookmarks")}
              >
                <span>书签云同步</span>
              </button>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "extensions" ? "page" : undefined}
                onClick={() => setPage("extensions")}
              >
                <span>自建插件中心</span>
              </button>
            </div>

            <div className="nav-group">
              <div className="nav-label">账号与系统</div>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "account" ? "page" : undefined}
                onClick={() => setPage("account")}
              >
                <span>账号与安全</span>
              </button>
              <button
                type="button"
                className="nav-btn"
                aria-current={page === "settings" ? "page" : undefined}
                onClick={() => setPage("settings")}
              >
                <span>设置与诊断</span>
              </button>
            </div>
          </nav>
        </div>

        <button
          type="button"
          className="sidebar-user"
          onClick={() => setPage("account")}
        >
          <span className="avatar" aria-hidden="true">{initials}</span>
          <span className="user-meta">
            <span className="user-email">{state.account ?? "本地模式（未登录）"}</span>
            <span className="user-sync">
              <span aria-hidden="true" className={`dot ${state.sync?.phase ?? ""}`} />
              <span>
                {state.sync
                  ? syncShortNames[state.sync.phase]
                  : state.account
                    ? "等待同步"
                    : "可离线启动环境"}
              </span>
            </span>
          </span>
        </button>
      </aside>

      <main className="main">
        {error && (
          <div role="alert" className="error-banner">
            <span>{error}</span>
            <button
              type="button"
              className="btn btn-subtle btn-sm"
              disabled={busy}
              onClick={async () => {
                await run(api => api.state());
                await refreshStatuses(allProfiles);
              }}
            >
              重新连接
            </button>
          </div>
        )}

        {page === "profiles" && (
          <Profiles
            state={state}
            profiles={allProfiles}
            processes={processes}
            pendingIds={pendingIds}
            busy={busy}
            onLogin={() => setPage("account")}
            onRefresh={async () => {
              await run(api => api.state());
              await refreshStatuses(allProfiles);
            }}
            onSync={() => run(api => api.syncNow())}
            onCreate={() => openEditor(null)}
            onEdit={profile => openEditor(profile)}
            onStart={profile => void handleStartProfile(profile)}
            onStop={profile => void handleStopProfile(profile)}
          />
        )}

        {page === "editor" && (
          <ProfileEditor
            key={editing?.id ?? "new"}
            initial={editing}
            busy={busy}
            onSave={handleSaveProfile}
            onNotify={notify}
          />
        )}

        {page === "templates" && (
          <Templates
            onApplyTemplate={templateName => {
              setEditing({
                id: "",
                name: `${templateName.slice(0, 8)}-01`,
                bookmarkMode: "account_shared",
              });
              setPage("editor");
              notify(`已载入模板「${templateName}」`);
            }}
            onNotify={notify}
          />
        )}

        {page === "proxies" && <Proxies onNotify={notify} />}

        {page === "bookmarks" && (
          <Bookmarks
            state={state}
            busy={busy}
            onSync={() => run(api => api.syncNow())}
            onLogin={() => setPage("account")}
            onNotify={notify}
          />
        )}

        {page === "extensions" && <Extensions onNotify={notify} />}

        {page === "account" && (
          <Account
            state={state}
            busy={busy}
            onLogin={input => run(api => api.login(input), true)}
            onOtp={target => run(api => api.requestOtp(target))}
            onLogout={clear => run(api => api.logout(clear))}
            onNotify={notify}
          />
        )}

        {page === "settings" && (
          <Settings theme={theme} onThemeChange={setTheme} onNotify={notify} />
        )}
      </main>

      {toast && (
        <div role="status" aria-live="polite" className="toast">
          {toast}
        </div>
      )}
    </div>
  );
}
