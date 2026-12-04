import { storageKey } from "./storage";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  invoke,
  invokeData,
  invokeProcess,
  SessionError,
  subscribeAuthState,
  subscribeOpenAccount,
  subscribeSyncStatus,
} from "./ipc";
import type {
  BookmarkNode,
  CloudFingerprint,
  CloudPlatform,
  ProfileProcess,
  ProfileRuntimeInput,
  ProfileSummary,
  Snapshot,
} from "./ipc";
import {
  BUILTIN_TEMPLATES,
  cloudFingerprintToMeta,
  cloudTemplateToProfileTemplate,
  loadCustomTemplates,
  loadProfileMetaMap,
  metaToCloudFingerprint,
  saveCustomTemplates,
  saveProfileMetaMap,
} from "./profileMeta";
import type { ProfileLocalMeta, ProfileTemplate } from "./profileMeta";
import { Account } from "./pages/Account";
import { BrandMark } from "./components/BrandMark";
import { Bookmarks } from "./pages/Bookmarks";
import type { BookmarkInitialChoice } from "./pages/Bookmarks";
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
const BOOKMARK_CHOICE_KEY = "vanta.bookmarkInitChoice.v1";
const signedOut: Snapshot = { account: null, profiles: [], sync: null };

const syncShortNames = {
  synced: "书签已同步",
  syncing: "书签同步中",
  offline_pending: "离线待同步",
  failed: "同步异常",
} as const;

function loadLocalProfiles(): ProfileSummary[] {
  try {
    const raw = window.localStorage.getItem(storageKey(LOCAL_PROFILES_KEY));
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) return parsed as ProfileSummary[];
    }
  } catch {
    // Ignore storage parse failure and fall back to a default local profile.
  }
  const initial: ProfileSummary[] = [
    {
      id:
        typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
          ? crypto.randomUUID()
          : "11111111-1111-4111-8111-111111111111",
      name: "本地默认隔离环境",
      bookmarkMode: "account_shared",
    },
  ];
  try {
    window.localStorage.setItem(storageKey(LOCAL_PROFILES_KEY), JSON.stringify(initial));
  } catch {
    // Ignore storage write failure.
  }
  return initial;
}

function loadBookmarkChoices(): Record<string, "merge" | "overwrite"> {
  try {
    const raw = window.localStorage.getItem(storageKey(BOOKMARK_CHOICE_KEY));
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return parsed as Record<string, "merge" | "overwrite">;
      }
    }
  } catch {
    // Ignore storage parse failure.
  }
  return {};
}

function saveBookmarkChoices(map: Record<string, "merge" | "overwrite">): void {
  try {
    window.localStorage.setItem(storageKey(BOOKMARK_CHOICE_KEY), JSON.stringify(map));
  } catch {
    // Ignore storage write failure.
  }
}

export function App() {
  const [state, setState] = useState<Snapshot>(signedOut);
  const [localProfiles, setLocalProfiles] = useState<ProfileSummary[]>(loadLocalProfiles);
  const [profileMeta, setProfileMeta] = useState<Record<string, ProfileLocalMeta>>(loadProfileMetaMap);
  const [customTemplates, setCustomTemplates] = useState<ProfileTemplate[]>(loadCustomTemplates);
  const [cloudTemplates, setCloudTemplates] = useState<ProfileTemplate[]>([]);
  const [processes, setProcesses] = useState<Record<string, ProfileProcess>>({});
  const [pendingIds, setPendingIds] = useState<Record<string, "starting" | "stopping">>({});
  const [profileErrors, setProfileErrors] = useState<Record<string, string>>({});
  const [page, setPage] = useState<Page>(() => {
    try {
      const view = window.sessionStorage.getItem("vanta.connectionPage");
      if (view === "settings" || view === "account") return view;
    } catch { /* The connection form can open again from the sidebar. */ }
    return "profiles";
  });
  useEffect(() => {
    try {
      if (page === "settings" || page === "account") window.sessionStorage.setItem("vanta.connectionPage", page);
      else window.sessionStorage.removeItem("vanta.connectionPage");
    } catch { /* Navigation remains available without session storage. */ }
  }, [page]);
  const [editing, setEditing] = useState<ProfileSummary | null>(null);
  const [editingMeta, setEditingMeta] = useState<ProfileLocalMeta | null>(null);
  const [editorSessionKey, setEditorSessionKey] = useState("new-0");
  const [bookmarkChoices, setBookmarkChoices] = useState<Record<string, "merge" | "overwrite">>(
    loadBookmarkChoices
  );
  const [showBookmarkChoiceModal, setShowBookmarkChoiceModal] = useState(false);
  const [bookmarkChoiceError, setBookmarkChoiceError] = useState("");
  const [bookmarkNodes, setBookmarkNodes] = useState<BookmarkNode[] | null>(null);
  const [theme, setTheme] = useState<Theme>("system");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [toast, setToast] = useState("");
  const epoch = useRef(0);
  const editorCounter = useRef(1);
  const toastTimer = useRef<number | undefined>(undefined);

  const allProfiles = useMemo(() => {
    const map = new Map<string, ProfileSummary>();
    for (const p of state.profiles) map.set(p.id, p);
    for (const p of localProfiles) {
      if (!map.has(p.id)) map.set(p.id, p);
    }
    return Array.from(map.values());
  }, [state.profiles, localProfiles]);

  const localProfileIds = useMemo(
    () => new Set(localProfiles.map(p => p.id)),
    [localProfiles]
  );

  const allTemplates = useMemo(() => {
    const map = new Map<string, ProfileTemplate>();
    for (const tpl of cloudTemplates) map.set(tpl.id, tpl);
    for (const tpl of customTemplates) {
      if (!map.has(tpl.id)) map.set(tpl.id, tpl);
    }
    for (const tpl of BUILTIN_TEMPLATES) {
      if (!map.has(tpl.id)) map.set(tpl.id, tpl);
    }
    return Array.from(map.values());
  }, [cloudTemplates, customTemplates]);

  const currentBookmarkChoice: BookmarkInitialChoice = state.account
    ? bookmarkChoices[state.account] ?? "pending"
    : "pending";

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
    const unsubOpen = subscribeOpenAccount(() => setPage("account"));
    const unsubAuth = subscribeAuthState(auth => {
      if (auth.authStatus === "revoked") {
        setState(signedOut);
        setBookmarkNodes(null);
        setCloudTemplates([]);
        setShowBookmarkChoiceModal(false);
        setPage("account");
        setError("当前设备会话已被吊销，请重新登录。");
      } else if (auth.authStatus === "signed_out") {
        setState(signedOut);
        setBookmarkNodes(null);
        setCloudTemplates([]);
        setShowBookmarkChoiceModal(false);
      }
    });
    const unsubSync = subscribeSyncStatus(event => {
      setState(prev => ({
        ...prev,
        sync: event.state ?? prev.sync,
      }));
      if (event.awaitingInitialChoice || event.state?.awaitingInitialChoice) {
        setBookmarkChoiceError("");
        setShowBookmarkChoiceModal(true);
      }
    });
    return () => {
      unsubOpen();
      unsubAuth();
      unsubSync();
    };
  }, []);

  async function refreshBookmarkTree(profileId?: string) {
    if (!window.vanta?.getBookmarkTree) return;
    try {
      const { state: nextState, data } = await invokeData(api => api.getBookmarkTree(profileId));
      setState(nextState);
      setBookmarkNodes(data);
    } catch {
      // Ignore if bookmark tree is not yet initialized.
    }
  }

  async function refreshCloudTemplates(showError = false) {
    if (!window.vanta?.listProfileTemplates) return;
    try {
      const { state: nextState, data } = await invokeData(api => api.listProfileTemplates());
      setState(nextState);
      setCloudTemplates(data.map(cloudTemplateToProfileTemplate));
    } catch (e) {
      if (e instanceof SessionError) {
        setState(signedOut);
        setCloudTemplates([]);
        setPage("account");
      }
      if (showError) {
        setError(e instanceof Error ? e.message : "加载云端模板失败。");
      }
    }
  }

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
  async function run(
    action: Parameters<typeof invoke>[0],
    openProfiles = false
  ): Promise<Snapshot | null> {
    const request = ++epoch.current;
    setBusy(true);
    setError("");
    try {
      const result = await invoke(action);
      if (request !== epoch.current) return null;
      setState(result);
      if (result.account && openProfiles) setPage("profiles");
      return result;
    } catch (e) {
      if (request === epoch.current) {
        if (e instanceof SessionError) {
          setState(signedOut);
          setPage("account");
        }
        setError(e instanceof Error ? e.message : "本地连接失败。");
      }
      return null;
    } finally {
      if (request === epoch.current) setBusy(false);
    }
  }

  useEffect(() => {
    void (async () => {
      const snapshot = await run(api => api.state());
      await refreshStatuses(localProfiles);
      if (snapshot?.account) {
        if (snapshot.sync?.awaitingInitialChoice || !loadBookmarkChoices()[snapshot.account]) {
          setShowBookmarkChoiceModal(true);
        }
        await refreshBookmarkTree();
        await refreshCloudTemplates();
      }
    })();
    return () => {
      epoch.current++;
    };
  }, []);

  async function handleStartProfile(profile: ProfileSummary) {
    setPendingIds(prev => ({ ...prev, [profile.id]: "starting" }));
    setProfileErrors(prev => {
      const next = { ...prev };
      delete next[profile.id];
      return next;
    });
    setError("");
    try {
      const { state: nextState, process } = await invokeProcess(api => api.startProfile(profile.id));
      setState(nextState);
      setProcesses(prev => ({ ...prev, [profile.id]: process }));
      notify(
        `已启动「${profile.name}」${process.readyMs != null ? `（冷启动 ${process.readyMs} ms）` : ""}`
      );
    } catch (e) {
      const message = e instanceof Error ? e.message : "启动浏览器失败。";
      setError(message);
      setProfileErrors(prev => ({ ...prev, [profile.id]: message }));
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
    setProfileErrors(prev => {
      const next = { ...prev };
      delete next[profile.id];
      return next;
    });
    setError("");
    try {
      const { state: nextState, process } = await invokeProcess(api => api.stopProfile(profile.id));
      setState(nextState);
      setProcesses(prev => ({ ...prev, [profile.id]: process }));
      notify(`已停止「${profile.name}」并回收进程组`);
    } catch (e) {
      const message = e instanceof Error ? e.message : "停止浏览器失败。";
      setError(message);
      setProfileErrors(prev => ({ ...prev, [profile.id]: message }));
    } finally {
      setPendingIds(prev => {
        const next = { ...prev };
        delete next[profile.id];
        return next;
      });
    }
  }

  function toCloudFingerprint(runtime: ProfileRuntimeInput, meta: ProfileLocalMeta): CloudFingerprint {
    return metaToCloudFingerprint(meta, runtime);
  }

  async function handleSaveProfile(
    profile: ProfileSummary,
    runtime: ProfileRuntimeInput,
    meta: ProfileLocalMeta
  ): Promise<boolean> {
    let savedProfile = profile;
    let savedToCloud = false;
    if (state.account && window.vanta?.saveProfile) {
      try {
        const isExistingCloud = state.profiles.some(p => p.id === profile.id);
        const { state: nextState, data } = await invokeData(api =>
          api.saveProfile({
            id: isExistingCloud ? profile.id : undefined,
            name: profile.name,
            bookmarkMode: profile.bookmarkMode,
            fingerprint: toCloudFingerprint(runtime, meta),
            proxy: runtime.proxy ?? null,
          })
        );
        setState(nextState);
        savedProfile = data;
        savedToCloud = true;
      } catch (e) {
        if (e instanceof SessionError) {
          setState(signedOut);
          setPage("account");
        }
        setError(e instanceof Error ? e.message : "保存云端环境失败。");
        return false;
      }
    }

    const result = await run(api => api.setProfileRuntime(savedProfile.id, runtime));
    if (!result) return false;
    setLocalProfiles(prev => {
      const exists = prev.some(p => p.id === savedProfile.id);
      let next: ProfileSummary[];
      if (savedToCloud) {
        if (!exists) return prev;
        next = prev.filter(p => p.id !== savedProfile.id);
      } else {
        next = exists ? prev.map(p => (p.id === savedProfile.id ? savedProfile : p)) : [savedProfile, ...prev];
      }
      try {
        window.localStorage.setItem(storageKey(LOCAL_PROFILES_KEY), JSON.stringify(next));
      } catch {
        // Ignore storage errors.
      }
      return next;
    });
    setProfileMeta(prev => {
      const next = { ...prev, [savedProfile.id]: meta };
      saveProfileMetaMap(next);
      return next;
    });
    setPage("profiles");
    notify(`环境「${savedProfile.name}」配置已写入凭据库，下次启动生效。`);
    return true;
  }

  async function handleDeleteProfile(profile: ProfileSummary): Promise<boolean> {
    if (state.account && window.vanta?.deleteProfile && state.profiles.some(p => p.id === profile.id)) {
      const deleted = await run(api => api.deleteProfile(profile.id));
      if (!deleted) return false;
    } else {
      const result = await run(api =>
        api.setProfileRuntime(profile.id, { fingerprint: null, proxy: null })
      );
      if (!result) return false;
    }
    setLocalProfiles(prev => {
      const next = prev.filter(p => p.id !== profile.id);
      try {
        window.localStorage.setItem(storageKey(LOCAL_PROFILES_KEY), JSON.stringify(next));
      } catch {
        // Ignore storage errors.
      }
      return next;
    });
    setProfileMeta(prev => {
      const next = { ...prev };
      delete next[profile.id];
      saveProfileMetaMap(next);
      return next;
    });
    setProcesses(prev => {
      const next = { ...prev };
      delete next[profile.id];
      return next;
    });
    setProfileErrors(prev => {
      const next = { ...prev };
      delete next[profile.id];
      return next;
    });
    notify(`已删除环境「${profile.name}」并清理凭据库配置。`);
    return true;
  }

  async function openEditor(profile: ProfileSummary | null, presetMeta?: ProfileLocalMeta | null) {
    let resolvedMeta: ProfileLocalMeta | null = null;
    if (presetMeta !== undefined) {
      resolvedMeta = presetMeta;
    } else if (profile?.id) {
      resolvedMeta = profileMeta[profile.id] ?? null;
      if (!resolvedMeta && state.account && window.vanta?.getProfile && state.profiles.some(p => p.id === profile.id)) {
        try {
          const { state: nextState, data } = await invokeData(api => api.getProfile(profile.id));
          setState(nextState);
          resolvedMeta = cloudFingerprintToMeta(data.fingerprint);
        } catch (e) {
          if (e instanceof SessionError) {
            setState(signedOut);
            setPage("account");
            setError(e.message);
            return;
          }
        }
      }
    }
    setEditing(profile);
    setEditingMeta(resolvedMeta);
    setEditorSessionKey(`${profile?.id || "new"}-${editorCounter.current++}`);
    setPage("editor");
  }

  async function handleSaveTemplate(template: ProfileTemplate): Promise<boolean> {
    if (state.account && window.vanta?.saveProfileTemplate) {
      setBusy(true);
      setError("");
      try {
        const { state: nextState, data } = await invokeData(api =>
          api.saveProfileTemplate({
            name: template.name,
            fingerprint: metaToCloudFingerprint(template.meta),
          })
        );
        setState(nextState);
        const cloudTpl = cloudTemplateToProfileTemplate(data);
        setCloudTemplates(prev => [cloudTpl, ...prev.filter(t => t.id !== cloudTpl.id)]);
        notify(`已保存云端模板「${cloudTpl.name}」`);
        return true;
      } catch (e) {
        if (e instanceof SessionError) {
          setState(signedOut);
          setCloudTemplates([]);
          setPage("account");
        }
        setError(e instanceof Error ? e.message : "保存云端模板失败。");
        return false;
      } finally {
        setBusy(false);
      }
    }
    setCustomTemplates(prev => {
      const next = [template, ...prev];
      saveCustomTemplates(next);
      return next;
    });
    notify(`已保存自定义模板「${template.name}」`);
    return true;
  }

  async function handleCloneTemplate(template: ProfileTemplate) {
    const clonedName = `${template.name} (副本)`;
    const cloned: ProfileTemplate = {
      ...template,
      id: `tpl-clone-${Date.now().toString(36)}`,
      name: clonedName,
      tag: "自定义模板",
      builtin: false,
      cloud: false,
      meta: { ...template.meta, templateName: clonedName },
    };
    if (state.account && window.vanta?.saveProfileTemplate) {
      await handleSaveTemplate(cloned);
      return;
    }
    setCustomTemplates(prev => {
      const next = [cloned, ...prev];
      saveCustomTemplates(next);
      return next;
    });
    notify(`已克隆模板「${cloned.name}」`);
  }

  async function handleGenerateProfile(
    platform: CloudPlatform,
    templateId?: string
  ): Promise<CloudFingerprint | null> {
    if (!window.vanta?.generateProfile) return null;
    setBusy(true);
    setError("");
    try {
      const { state: nextState, data } = await invokeData(api =>
        api.generateProfile(platform, templateId)
      );
      setState(nextState);
      return data;
    } catch (e) {
      if (e instanceof SessionError) {
        setState(signedOut);
        setCloudTemplates([]);
        setPage("account");
      }
      setError(e instanceof Error ? e.message : "云端生成指纹预览失败。");
      return null;
    } finally {
      setBusy(false);
    }
  }

  async function handleApplyTemplate(template: ProfileTemplate) {
    let nextMeta = template.meta;
    if (state.account && window.vanta?.generateProfile) {
      const platform: CloudPlatform = template.meta.uaPlatform === "Windows" ? "windows" : "macos";
      const fp = await handleGenerateProfile(platform, template.cloud ? template.id : undefined);
      if (!fp) return;
      nextMeta = cloudFingerprintToMeta(fp, template.meta);
    }
    await openEditor(
      {
        id: "",
        name: `${template.name.slice(0, 12)}-01`,
        bookmarkMode: template.bookmarkMode,
      },
      nextMeta
    );
    notify(`已套用模板「${template.name}」参数`);
  }

  async function handleGenerateCloudProfile(platform: CloudPlatform) {
    const fp = await handleGenerateProfile(platform);
    if (!fp) return;
    const nextMeta = cloudFingerprintToMeta(fp);
    await openEditor(
      {
        id: "",
        name: `Cloud-${platform.toUpperCase()}-01`,
        bookmarkMode: "account_shared",
      },
      nextMeta
    );
    notify("已通过云端生成新环境指纹参数预览。");
  }

  function handleDeleteTemplate(id: string) {
    setCustomTemplates(prev => {
      const next = prev.filter(t => t.id !== id);
      saveCustomTemplates(next);
      return next;
    });
    notify("已删除自定义模板");
  }

  async function handleLogin(input: Parameters<typeof invoke>[0] extends never ? never : import("./ipc").LoginInput) {
    const result = await run(api => api.login(input), true);
    if (!result) return false;
    if (result.account) {
      if (!bookmarkChoices[result.account]) {
        setBookmarkChoiceError("");
        setShowBookmarkChoiceModal(true);
      }
      await refreshBookmarkTree();
      await refreshCloudTemplates();
    }
    return true;
  }

  async function handleLogout(clearLocalData: boolean) {
    const prevAccount = state.account;
    const result = await run(api => api.logout(clearLocalData));
    if (!result) return false;
    setBookmarkNodes(null);
    setCloudTemplates([]);
    if (clearLocalData && prevAccount) {
      setBookmarkChoices(prev => {
        const next = { ...prev };
        delete next[prevAccount];
        saveBookmarkChoices(next);
        return next;
      });
      setShowBookmarkChoiceModal(false);
      notify("已退出登录并清除本地账号书签与待同步操作。");
    } else {
      setShowBookmarkChoiceModal(false);
      notify("已退出登录，本地书签与待同步队列已保留。");
    }
    return true;
  }

  async function handleResolveBookmarkChoice(choice: "merge" | "overwrite") {
    if (!state.account) return;
    setBookmarkChoiceError("");
    const result = window.vanta?.resolveInitialBookmarks
      ? await run(api => api.resolveInitialBookmarks(choice))
      : await run(api => api.syncNow());
    if (!result) {
      setBookmarkChoiceError("同步请求未成功，本地书签树保持未替换，请稍后重试。");
      return;
    }
    const account = state.account;
    setBookmarkChoices(prev => {
      const next = { ...prev, [account]: choice };
      saveBookmarkChoices(next);
      return next;
    });
    setShowBookmarkChoiceModal(false);
    await refreshBookmarkTree();
    notify(
      choice === "merge"
        ? "已选择「合并到账号书签」并完成同步。"
        : "已选择「以云端覆盖本地」并完成同步。"
    );
  }

  async function handleVerifyAuthForExtensions(): Promise<{ ok: boolean; error?: string }> {
    if (!state.account) {
      return { ok: false, error: "授权校验失败：请先登录自建账号后再管理插件库。" };
    }
    const request = ++epoch.current;
    setBusy(true);
    try {
      const result = await invoke(api => api.state());
      if (request !== epoch.current) return { ok: false, error: "状态已更新，请重试。" };
      setState(result);
      if (!result.account) {
        return { ok: false, error: "授权校验失败：当前会话已失效，请重新登录。" };
      }
      return { ok: true };
    } catch (e) {
      const message = e instanceof Error ? e.message : "授权校验失败。";
      if (e instanceof SessionError) {
        setState(signedOut);
      }
      return { ok: false, error: `授权校验失败：${message}` };
    } finally {
      if (request === epoch.current) setBusy(false);
    }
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
              <BrandMark />
              <div className="brand-copy">
                <span className="brand-name" lang="en">Vexel</span>
                <span className="brand-sub">棱境</span>
              </div>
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
                onClick={() => {
                  setPage("templates");
                  if (state.account) void refreshCloudTemplates();
                }}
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
                setProfileErrors({});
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
            localProfileIds={localProfileIds}
            profileMeta={profileMeta}
            processes={processes}
            pendingIds={pendingIds}
            profileErrors={profileErrors}
            busy={busy}
            bookmarkChoicePending={Boolean(state.account && currentBookmarkChoice === "pending")}
            onOpenBookmarkChoice={() => {
              setBookmarkChoiceError("");
              setShowBookmarkChoiceModal(true);
            }}
            onLogin={() => setPage("account")}
            onRefresh={async () => {
              setProfileErrors({});
              await run(api => api.state());
              await refreshStatuses(allProfiles);
            }}
            onSync={() => void run(api => api.syncNow())}
            onCreate={() => void openEditor(null)}
            onEdit={profile => void openEditor(profile)}
            onDelete={handleDeleteProfile}
            onStart={profile => void handleStartProfile(profile)}
            onStop={profile => void handleStopProfile(profile)}
          />
        )}

        {page === "editor" && (
          <ProfileEditor
            key={editorSessionKey}
            initial={editing}
            initialMeta={editingMeta}
            busy={busy}
            onSave={handleSaveProfile}
            onSaveTemplate={handleSaveTemplate}
            onGenerateProfile={
              state.account && window.vanta?.generateProfile ? handleGenerateProfile : undefined
            }
            onCancel={() => setPage("profiles")}
            onNotify={notify}
          />
        )}

        {page === "templates" && (
          <Templates
            templates={allTemplates}
            signedIn={Boolean(state.account)}
            busy={busy}
            onApplyTemplate={template => void handleApplyTemplate(template)}
            onCloneTemplate={template => void handleCloneTemplate(template)}
            onDeleteTemplate={handleDeleteTemplate}
            onCreateCustom={() => void openEditor(null)}
            onGenerateCloudProfile={
              state.account && window.vanta?.generateProfile
                ? platform => void handleGenerateCloudProfile(platform)
                : undefined
            }
            onRefreshTemplates={
              state.account && window.vanta?.listProfileTemplates
                ? () => void refreshCloudTemplates(true)
                : undefined
            }
          />
        )}

        {page === "proxies" && <Proxies onNotify={notify} />}

        {page === "bookmarks" && (
          <Bookmarks
            state={state}
            profiles={allProfiles}
            bookmarkNodes={bookmarkNodes}
            busy={busy}
            initialChoice={currentBookmarkChoice}
            onOpenInitialChoice={() => {
              setBookmarkChoiceError("");
              setShowBookmarkChoiceModal(true);
            }}
            onSpaceChange={profileId => void refreshBookmarkTree(profileId)}
            onSync={profileId => {
              void (async () => {
                const ok = await run(api => api.syncNow(profileId));
                if (ok) await refreshBookmarkTree(profileId);
              })();
            }}
            onLogin={() => setPage("account")}
            onGoAccount={() => setPage("account")}
            onNotify={notify}
          />
        )}

        {page === "extensions" && (
          <Extensions
            state={state}
            profiles={allProfiles}
            busy={busy}
            onVerifyAuth={handleVerifyAuthForExtensions}
            onSessionExpired={() => {
              setState(signedOut);
              setBookmarkNodes(null);
              setCloudTemplates([]);
            }}
            onLogin={() => setPage("account")}
            onNotify={notify}
          />
        )}

        {page === "account" && (
          <Account
            state={state}
            busy={busy}
            onLogin={handleLogin}
            onOtp={async target => Boolean(await run(api => api.requestOtp(target)))}
            onLogout={handleLogout}
            onNotify={notify}
          />
        )}

        {page === "settings" && (
          <Settings profiles={allProfiles} account={state.account} theme={theme} onThemeChange={setTheme} onNotify={notify} />
        )}
      </main>

      {state.account && showBookmarkChoiceModal && (
        <div className="modal-backdrop" role="presentation">
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="bookmark-merge-title"
            className="modal-dialog modal-dialog-lg"
          >
            <div className="modal-head">
              <h2 id="bookmark-merge-title" className="card-title">首次登录书签冲突处理</h2>
            </div>
            <div className="modal-body stack-md">
              <p className="subtle-text">
                检测到本机存在未同步的本地书签，且账号 <strong>{state.account}</strong> 已开启云端书签栏同步。
                <strong>在您做出明确选择前，本地书签树不会被替换。</strong>
              </p>

              {bookmarkChoiceError && (
                <div role="alert" className="error-banner">
                  <span>{bookmarkChoiceError}</span>
                </div>
              )}

              <div className="choice-grid">
                <div className="choice-card">
                  <div className="actions-row">
                    <h3 className="card-title">合并到账号书签</h3>
                    <span className="badge accent">推荐</span>
                  </div>
                  <p className="subtle-text">
                    保留本地「书签栏」与「其他书签」节点，按父子依赖合并至云端账号书签树并提交同步，避免本地收藏丢失。
                  </p>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    disabled={busy}
                    onClick={() => void handleResolveBookmarkChoice("merge")}
                  >
                    {busy ? "同步中…" : "合并到账号书签"}
                  </button>
                </div>

                <div className="choice-card">
                  <div className="actions-row">
                    <h3 className="card-title">以云端覆盖本地</h3>
                    <span className="badge warn">覆盖本地</span>
                  </div>
                  <p className="subtle-text">
                    放弃本机当前未同步的本地书签改动，直接拉取云端账号最新快照替换本地书签树。
                  </p>
                  <button
                    type="button"
                    className="btn btn-subtle btn-sm"
                    disabled={busy}
                    onClick={() => void handleResolveBookmarkChoice("overwrite")}
                  >
                    {busy ? "同步中…" : "以云端覆盖本地"}
                  </button>
                </div>
              </div>
            </div>
            <div className="modal-foot">
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                disabled={busy}
                onClick={() => {
                  setShowBookmarkChoiceModal(false);
                  notify("已暂缓处理，当前本地书签树保持原样、未被替换。");
                }}
              >
                暂不处理（保留本地树）
              </button>
            </div>
          </div>
        </div>
      )}

      {toast && (
        <div role="status" aria-live="polite" className="toast">
          {toast}
        </div>
      )}
    </div>
  );
}
