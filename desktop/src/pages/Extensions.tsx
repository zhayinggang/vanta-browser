import { storageKey } from "../storage";
import { useState } from "react";
import type { ChangeEvent, FormEvent } from "react";
import { invoke, invokeData, SessionError } from "../ipc";
import type { ExtensionPackage, ProfileSummary, Snapshot, StagedExtension } from "../ipc";

export interface ExtensionItem {
  id: string;
  crxId: string;
  source: "store" | "crx";
  tag: "MV3" | "CRX";
  name: string;
  version: string;
  sha256?: string;
  fileName?: string;
  assignment: "account_global" | "profile_specific";
  profileIds: string[];
  enabled: boolean;
  autoUpgrade: boolean;
}

interface Props {
  state: Snapshot;
  profiles: ProfileSummary[];
  busy: boolean;
  onVerifyAuth(): Promise<{ ok: boolean; error?: string }>;
  onSessionExpired?(): void;
  onLogin(): void;
  onNotify(message: string): void;
}

const EXTENSIONS_KEY = "vanta.extensions.v1";

const INITIAL_EXTENSIONS: ExtensionItem[] = [
  {
    id: "ext-store-ublock",
    crxId: "cjpalhdlnbpafiamejdnhcphjbkeiagm",
    source: "store",
    tag: "MV3",
    name: "uBlock Origin Lite",
    version: "2026.11.1",
    assignment: "account_global",
    profileIds: [],
    enabled: true,
    autoUpgrade: false,
  },
  {
    id: "ext-private-helper",
    crxId: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    source: "crx",
    tag: "CRX",
    name: "团队跨境风控助手（私有包）",
    version: "1.4.2",
    fileName: "vanta-risk-helper-1.4.2.crx",
    assignment: "profile_specific",
    profileIds: [],
    enabled: true,
    autoUpgrade: false,
  },
];

function loadExtensions(): ExtensionItem[] {
  try {
    const raw = window.localStorage.getItem(storageKey(EXTENSIONS_KEY));
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) return parsed as ExtensionItem[];
    }
  } catch {
    // Ignore storage parse failure.
  }
  return INITIAL_EXTENSIONS;
}

function saveExtensions(list: ExtensionItem[]): void {
  try {
    window.localStorage.setItem(storageKey(EXTENSIONS_KEY), JSON.stringify(list));
  } catch {
    // Ignore storage write failure.
  }
}

const CHROME_EXT_ID_RE = /^[a-p]{32}$/;
const VERSION_RE = /^\d+(\.\d+){0,3}$/;
const SHA256_RE = /^[0-9a-fA-F]{64}$/;

function extractStoreExtensionId(raw: string): string | null {
  const trimmed = raw.trim();
  if (CHROME_EXT_ID_RE.test(trimmed)) return trimmed;
  try {
    const url = new URL(trimmed);
    const validHost =
      url.hostname === "chromewebstore.google.com" || url.hostname === "chrome.google.com";
    if (!validHost) return null;
    const segments = url.pathname.split("/").filter(Boolean);
    const last = segments[segments.length - 1] ?? "";
    if (CHROME_EXT_ID_RE.test(last)) return last;
  } catch {
    return null;
  }
  return null;
}

function syntheticCrxId(seed: string): string {
  let hash = 0;
  for (let i = 0; i < seed.length; i++) {
    hash = (hash * 31 + seed.charCodeAt(i)) >>> 0;
  }
  let out = "";
  for (let i = 0; i < 32; i++) {
    hash = (hash * 1664525 + 1013904223) >>> 0;
    out += String.fromCharCode(97 + (hash % 16));
  }
  return out;
}

export function Extensions({
  state,
  profiles,
  busy,
  onVerifyAuth,
  onSessionExpired,
  onLogin,
  onNotify,
}: Props) {
  const [items, setItems] = useState<ExtensionItem[]>(loadExtensions);
  const [filter, setFilter] = useState<"all" | "enabled" | "account_global" | "profile_specific">("all");
  const [pageError, setPageError] = useState("");
  const [modal, setModal] = useState<"crx" | "store" | null>(null);
  const [scopeEditing, setScopeEditing] = useState<ExtensionItem | null>(null);
  const [stageTarget, setStageTarget] = useState<ExtensionItem | null>(null);
  const [stageProfileId, setStageProfileId] = useState("");
  const [staging, setStaging] = useState(false);
  const [stagedMap, setStagedMap] = useState<
    Record<string, { profileId: string; staged: StagedExtension }>
  >({});

  // Shared modal form state
  const [modalError, setModalError] = useState("");
  const [extName, setExtName] = useState("");
  const [extVersion, setExtVersion] = useState("1.0.0");
  const [crxFileName, setCrxFileName] = useState("");
  const [crxSha256, setCrxSha256] = useState("");
  const [uploadedPkg, setUploadedPkg] = useState<ExtensionPackage | null>(null);
  const [uploadingNative, setUploadingNative] = useState(false);
  const [storeInput, setStoreInput] = useState("");
  const [assignment, setAssignment] = useState<"account_global" | "profile_specific">("account_global");
  const [selectedProfileIds, setSelectedProfileIds] = useState<string[]>([]);
  const [autoUpgrade, setAutoUpgrade] = useState(false);

  function updateItems(updater: (prev: ExtensionItem[]) => ExtensionItem[]) {
    setItems(prev => {
      const next = updater(prev);
      saveExtensions(next);
      return next;
    });
  }

  function resetModalState() {
    setModalError("");
    setExtName("");
    setExtVersion("1.0.0");
    setCrxFileName("");
    setCrxSha256("");
    setUploadedPkg(null);
    setStoreInput("");
    setAssignment("account_global");
    setSelectedProfileIds([]);
    setAutoUpgrade(false);
  }

  function openModal(kind: "crx" | "store") {
    resetModalState();
    setPageError("");
    setModal(kind);
  }

  function openScopeModal(ext: ExtensionItem) {
    setModalError("");
    setAssignment(ext.assignment);
    setSelectedProfileIds(ext.profileIds);
    setScopeEditing(ext);
  }

  function openStageModal(ext: ExtensionItem) {
    setModalError("");
    setPageError("");
    setStageProfileId(ext.profileIds[0] ?? profiles[0]?.id ?? "");
    setStageTarget(ext);
  }

  async function handleNativeUpload() {
    if (!window.vanta?.uploadExtension) return;
    setModalError("");
    const auth = await onVerifyAuth();
    if (!auth.ok) {
      setModalError(auth.error ?? "授权校验失败，请先登录自建账号后重试。");
      return;
    }
    setUploadingNative(true);
    try {
      const { data: pkg } = await invokeData(api => api.uploadExtension());
      setUploadedPkg(pkg);
      setCrxFileName(`${pkg.crxId}.crx`);
      setExtVersion(pkg.version || "1.0.0");
      setCrxSha256(pkg.sha256 || "");
      if (!extName.trim()) {
        setExtName(`私有扩展 ${pkg.crxId.slice(0, 8)}`);
      }
      onNotify(`已通过原生通道上传 .crx 扩展包（v${pkg.version}）`);
    } catch (e) {
      if (e instanceof SessionError) onSessionExpired?.();
      setModalError(e instanceof Error ? e.message : "原生上传 .crx 扩展包失败。");
    } finally {
      setUploadingNative(false);
    }
  }

  function toggleProfileId(id: string) {
    setSelectedProfileIds(prev =>
      prev.includes(id) ? prev.filter(item => item !== id) : [...prev, id]
    );
  }

  function handleCrxFileChange(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0];
    if (!file) {
      setCrxFileName("");
      return;
    }
    setCrxFileName(file.name);
    if (!file.name.toLowerCase().endsWith(".crx")) {
      setModalError("仅支持上传签名后的 .crx 扩展包文件。");
      return;
    }
    setModalError("");
    if (!extName.trim()) {
      setExtName(file.name.replace(/\.crx$/i, ""));
    }
  }

  async function handleAddSubmit(event: FormEvent) {
    event.preventDefault();
    setModalError("");

    const cleanName = extName.trim();
    if (!cleanName) {
      setModalError("请填写扩展名称。");
      return;
    }

    if (assignment === "profile_specific" && selectedProfileIds.length === 0) {
      setModalError("指定环境分配模式请至少选择一个目标环境。");
      return;
    }

    let crxId = "";
    let version = extVersion.trim() || "1.0.0";
    let sha256: string | undefined;
    let fileName: string | undefined;

    if (modal === "crx") {
      if (uploadedPkg) {
        crxId = uploadedPkg.crxId;
        version = uploadedPkg.version || version;
        sha256 = uploadedPkg.sha256 || undefined;
        fileName = crxFileName || `${uploadedPkg.crxId}.crx`;
      } else {
        if (!crxFileName || !crxFileName.toLowerCase().endsWith(".crx")) {
          setModalError("请选择有效的 .crx 扩展包文件（仅支持签名后的 .crx）。");
          return;
        }
        if (!VERSION_RE.test(version)) {
          setModalError("请填写规范的扩展版本号（如 1.0.0）。");
          return;
        }
        const cleanSha = crxSha256.trim();
        if (cleanSha && !SHA256_RE.test(cleanSha)) {
          setModalError("SHA-256 摘要须为 64 位十六进制字符，或留空由服务端计算。");
          return;
        }
        crxId = syntheticCrxId(`${crxFileName}:${version}`);
        sha256 = cleanSha || undefined;
        fileName = crxFileName;
      }
    } else {
      const parsedId = extractStoreExtensionId(storeInput);
      if (!parsedId) {
        setModalError("请输入有效的 32 位 Chrome 扩展 ID 或 Chrome Web Store 详情链接。");
        return;
      }
      crxId = parsedId;
      version = "商店最新版";
    }

    const auth = await onVerifyAuth();
    if (!auth.ok) {
      setModalError(auth.error ?? "授权校验失败，请先登录自建账号后重试。");
      return;
    }

    let remoteAssignmentId: string | undefined;
    if (modal === "store" && window.vanta?.favoriteExtension) {
      try {
        const { data: pkg } = await invokeData(api => api.favoriteExtension(crxId));
        crxId = pkg.crxId;
        version = pkg.version || version;
        sha256 = pkg.sha256 || sha256;
      } catch (e) {
        if (e instanceof SessionError) onSessionExpired?.();
        setModalError(e instanceof Error ? e.message : "收藏扩展失败。");
        return;
      }
    }

    if (window.vanta?.saveExtensionAssignment) {
      try {
        const targetProfileId =
          assignment === "profile_specific" ? (selectedProfileIds[0] ?? null) : null;
        const { data: saved } = await invokeData(api =>
          api.saveExtensionAssignment({
            crxId,
            version,
            scope: assignment === "account_global" ? "global" : "profile",
            targetProfileId,
            enabled: true,
            autoUpdate: autoUpgrade,
          })
        );
        remoteAssignmentId = saved.id;
      } catch (e) {
        if (e instanceof SessionError) onSessionExpired?.();
        setModalError(e instanceof Error ? e.message : "保存云端扩展分配失败。");
        return;
      }
    }

    const created: ExtensionItem = {
      id:
        remoteAssignmentId ??
        `ext-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
      crxId,
      source: modal === "crx" ? "crx" : "store",
      tag: modal === "crx" ? "CRX" : "MV3",
      name: cleanName,
      version,
      sha256,
      fileName,
      assignment,
      profileIds: assignment === "profile_specific" ? [...selectedProfileIds] : [],
      enabled: true,
      autoUpgrade,
    };

    updateItems(prev => [created, ...prev]);
    setModal(null);
    onNotify(
      modal === "crx"
        ? `已添加私有插件「${cleanName}」（${assignment === "account_global" ? "账号全局" : `已分配 ${selectedProfileIds.length} 个环境`}）`
        : `已从 Chrome Web Store 收藏「${cleanName}」`
    );
  }

  async function handleScopeSave(event: FormEvent) {
    event.preventDefault();
    if (!scopeEditing) return;
    setModalError("");

    if (assignment === "profile_specific" && selectedProfileIds.length === 0) {
      setModalError("指定环境分配模式请至少选择一个目标环境。");
      return;
    }

    const auth = await onVerifyAuth();
    if (!auth.ok) {
      setModalError(auth.error ?? "授权校验失败，无法更新插件分配策略。");
      return;
    }

    const targetId = scopeEditing.id;
    const targetName = scopeEditing.name;
    let nextId = targetId;
    if (window.vanta?.saveExtensionAssignment) {
      try {
        const targetProfileId =
          assignment === "profile_specific" ? (selectedProfileIds[0] ?? null) : null;
        const { data: saved } = await invokeData(api =>
          api.saveExtensionAssignment({
            id: scopeEditing.id,
            crxId: scopeEditing.crxId,
            version: scopeEditing.version,
            scope: assignment === "account_global" ? "global" : "profile",
            targetProfileId,
            enabled: scopeEditing.enabled,
            autoUpdate: scopeEditing.autoUpgrade,
          })
        );
        nextId = saved.id || targetId;
      } catch (e) {
        if (e instanceof SessionError) onSessionExpired?.();
        setModalError(e instanceof Error ? e.message : "同步云端扩展分配范围失败。");
        return;
      }
    }
    updateItems(prev =>
      prev.map(item =>
        item.id === targetId
          ? {
              ...item,
              id: nextId,
              assignment,
              profileIds: assignment === "profile_specific" ? [...selectedProfileIds] : [],
            }
          : item
      )
    );
    setScopeEditing(null);
    onNotify(
      `已更新「${targetName}」分配范围：${
        assignment === "account_global" ? "账号全局" : `指定 ${selectedProfileIds.length} 个环境`
      }`
    );
  }

  async function handleStageSubmit(event: FormEvent) {
    event.preventDefault();
    if (!stageTarget) return;
    setModalError("");
    if (!stageProfileId) {
      setModalError("请选择要暂存的目标环境。");
      return;
    }
    const auth = await onVerifyAuth();
    if (!auth.ok) {
      setModalError(auth.error ?? "授权校验失败，无法暂存扩展到目标环境。");
      return;
    }
    if (!window.vanta?.stageProfileExtension) {
      setModalError("本地守护进程暂未提供扩展暂存接口。");
      return;
    }
    setStaging(true);
    try {
      const { data: staged } = await invokeData(api =>
        api.stageProfileExtension(stageProfileId, stageTarget.id)
      );
      setStagedMap(prev => ({
        ...prev,
        [stageTarget.id]: { profileId: stageProfileId, staged },
      }));
      const profileName = profileNameMap.get(stageProfileId) ?? stageProfileId.slice(0, 8);
      const targetName = stageTarget.name;
      setStageTarget(null);
      onNotify(`已将「${targetName}」暂存至环境「${profileName}」（${staged.kind} · v${staged.version}）`);
    } catch (e) {
      if (e instanceof SessionError) onSessionExpired?.();
      setModalError(e instanceof Error ? e.message : "暂存扩展到环境失败。");
    } finally {
      setStaging(false);
    }
  }

  async function toggleField(ext: ExtensionItem, field: "enabled" | "autoUpgrade") {
    setPageError("");
    const auth = await onVerifyAuth();
    if (!auth.ok) {
      setPageError(auth.error ?? "授权校验失败，请重新登录后再修改插件策略。");
      return;
    }
    const nextValue = !ext[field];
    if (window.vanta?.saveExtensionAssignment) {
      try {
        await invokeData(api =>
          api.saveExtensionAssignment({
            id: ext.id,
            crxId: ext.crxId,
            version: ext.version,
            scope: ext.assignment === "account_global" ? "global" : "profile",
            targetProfileId:
              ext.assignment === "profile_specific" ? (ext.profileIds[0] ?? null) : null,
            enabled: field === "enabled" ? nextValue : ext.enabled,
            autoUpdate: field === "autoUpgrade" ? nextValue : ext.autoUpgrade,
          })
        );
      } catch (e) {
        if (e instanceof SessionError) onSessionExpired?.();
        setPageError(e instanceof Error ? e.message : "同步云端扩展策略失败。");
        return;
      }
    }
    updateItems(prev =>
      prev.map(item => (item.id === ext.id ? { ...item, [field]: nextValue } : item))
    );
    if (field === "enabled") {
      onNotify(`已${nextValue ? "启用" : "停用"}插件「${ext.name}」`);
    } else {
      onNotify(`「${ext.name}」自动升级已设为${nextValue ? "开启" : "关闭（手动确认）"}`);
    }
  }

  async function removeItem(ext: ExtensionItem) {
    if (window.vanta?.deleteExtensionAssignment && state.account) {
      try {
        await invoke(api => api.deleteExtensionAssignment(ext.id));
      } catch (e) {
        if (e instanceof SessionError) onSessionExpired?.();
        setPageError(e instanceof Error ? e.message : "取消云端扩展分配失败。");
        return;
      }
    }
    updateItems(prev => prev.filter(item => item.id !== ext.id));
    onNotify(`已从插件库移除「${ext.name}」`);
  }

  const profileNameMap = new Map(profiles.map(p => [p.id, p.name]));

  const visibleItems = items.filter(ext => {
    if (filter === "enabled") return ext.enabled;
    if (filter === "account_global") return ext.assignment === "account_global";
    if (filter === "profile_specific") return ext.assignment === "profile_specific";
    return true;
  });

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">自建插件中心 (Manifest V3)</h1>
          <p className="page-desc">
            支持 Chrome 应用商店收藏与私有 .crx 签名包分发；环境级分配覆盖账号全局策略，扩展数据随 Profile 物理隔离。
          </p>
        </div>
        <div className="actions-row">
          <button
            type="button"
            className="btn btn-subtle"
            disabled={busy}
            onClick={() => openModal("crx")}
          >
            上传私有 .crx
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => openModal("store")}
          >
            从应用商店收藏
          </button>
        </div>
      </div>

      {!state.account && (
        <div role="status" className="warn-banner">
          <span>当前处于未登录状态：上传私有 .crx、收藏商店插件与变更分发策略需要已登录的自建账号授权。</span>
          <button type="button" className="btn btn-subtle btn-sm" onClick={onLogin}>
            前往登录
          </button>
        </div>
      )}

      {pageError && (
        <div role="alert" className="error-banner">
          <span>{pageError}</span>
          <button
            type="button"
            className="btn btn-subtle btn-sm"
            onClick={() => setPageError("")}
          >
            关闭提示
          </button>
        </div>
      )}

      <div className="toolbar">
        <div className="filter-pills" role="group" aria-label="筛选插件">
          <button
            type="button"
            className={`filter-pill ${filter === "all" ? "active" : ""}`}
            onClick={() => setFilter("all")}
          >
            全部插件 ({items.length})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === "enabled" ? "active" : ""}`}
            onClick={() => setFilter("enabled")}
          >
            已启用 ({items.filter(i => i.enabled).length})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === "account_global" ? "active" : ""}`}
            onClick={() => setFilter("account_global")}
          >
            账号全局 ({items.filter(i => i.assignment === "account_global").length})
          </button>
          <button
            type="button"
            className={`filter-pill ${filter === "profile_specific" ? "active" : ""}`}
            onClick={() => setFilter("profile_specific")}
          >
            指定环境 ({items.filter(i => i.assignment === "profile_specific").length})
          </button>
        </div>
      </div>

      {visibleItems.length > 0 ? (
        <div className="grid-2">
          {visibleItems.map(ext => {
            const assignedNames = ext.profileIds
              .map(id => profileNameMap.get(id) ?? id.slice(0, 8))
              .join("、");
            const scopeLabel =
              ext.assignment === "account_global"
                ? "账号全局自动安装"
                : ext.profileIds.length > 0
                  ? `指定环境（${ext.profileIds.length}）：${assignedNames}`
                  : "指定环境（未绑定具体环境）";

            return (
              <article key={ext.id} className="card ext-card">
                <div className="ext-top">
                  <div className="ext-meta">
                    <div className="ext-icon" aria-hidden="true">{ext.tag}</div>
                    <div className="stack-xs">
                      <h2 className="card-title">{ext.name}</h2>
                      <div className="subtle-text">{scopeLabel}</div>
                      <div className="subtle-text mono">
                        {ext.version} · ID {ext.crxId.slice(0, 12)}…
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    className="switch"
                    role="switch"
                    aria-checked={ext.enabled}
                    aria-label={`启用 ${ext.name}`}
                    disabled={busy}
                    onClick={() => void toggleField(ext, "enabled")}
                  />
                </div>
                <div className="ext-foot">
                  <div className="actions-row">
                    <span className={`badge ${ext.source === "crx" ? "accent" : ""}`}>
                      {ext.source === "crx" ? "私有 .crx" : "应用商店收藏"}
                    </span>
                    <span className={`badge ${ext.assignment === "account_global" ? "ok" : "warn"}`}>
                      {ext.assignment === "account_global" ? "账号全局" : "指定环境"}
                    </span>
                    {stagedMap[ext.id] && (
                      <span className="badge ok">
                        已暂存 · {profileNameMap.get(stagedMap[ext.id].profileId) ?? stagedMap[ext.id].profileId.slice(0, 8)}（v{stagedMap[ext.id].staged.version}）
                      </span>
                    )}
                  </div>
                  <div className="actions-row">
                    {window.vanta?.stageProfileExtension && (
                      <button
                        type="button"
                        className="btn btn-subtle btn-sm"
                        disabled={busy || profiles.length === 0}
                        onClick={() => openStageModal(ext)}
                      >
                        暂存到环境
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      disabled={busy}
                      onClick={() => openScopeModal(ext)}
                    >
                      分配范围
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      role="switch"
                      aria-checked={ext.autoUpgrade}
                      aria-label={`自动升级 ${ext.name}`}
                      disabled={busy}
                      onClick={() => void toggleField(ext, "autoUpgrade")}
                    >
                      自动升级：{ext.autoUpgrade ? "开" : "关（手动确认）"}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm"
                      onClick={() => void removeItem(ext)}
                    >
                      移除
                    </button>
                  </div>
                </div>
              </article>
            );
          })}
        </div>
      ) : (
        <section className="card empty-state">
          <span>当前筛选条件下没有插件。</span>
        </section>
      )}

      {modal && (
        <div className="modal-backdrop" role="presentation">
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="ext-modal-title"
            className="modal-dialog"
          >
            <div className="modal-head">
              <h2 id="ext-modal-title" className="card-title">
                {modal === "crx" ? "上传私有 .crx 扩展包" : "从 Chrome Web Store 收藏扩展"}
              </h2>
            </div>

            <form className="modal-body stack-md" onSubmit={e => void handleAddSubmit(e)}>
              {modalError && (
                <div role="alert" className="error-banner">
                  <span>{modalError}</span>
                </div>
              )}

              {modal === "crx" ? (
                <>
                  {window.vanta?.uploadExtension && (
                    <div className="field">
                      <label>原生通道上传（校验签名与 SHA-256 并入私有包库）</label>
                      <div className="actions-row">
                        <button
                          type="button"
                          className="btn btn-subtle btn-sm"
                          disabled={busy || uploadingNative}
                          onClick={() => void handleNativeUpload()}
                        >
                          {uploadingNative ? "上传验签中…" : "通过原生文件框上传 .crx"}
                        </button>
                        {uploadedPkg && (
                          <span className="badge ok mono">
                            已上传 {uploadedPkg.crxId.slice(0, 12)}… · v{uploadedPkg.version}
                          </span>
                        )}
                      </div>
                    </div>
                  )}
                  <div className="field">
                    <label htmlFor="ext-crx-file">选择 .crx 签名扩展包</label>
                    <input
                      id="ext-crx-file"
                      type="file"
                      accept=".crx"
                      className="input file-input"
                      onChange={handleCrxFileChange}
                    />
                    {crxFileName && (
                      <div className="subtle-text mono">已选文件：{crxFileName}</div>
                    )}
                  </div>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor="ext-name">扩展名称</label>
                      <input
                        id="ext-name"
                        className="input"
                        placeholder="例如：内部审计助手"
                        value={extName}
                        onChange={e => setExtName(e.target.value)}
                      />
                    </div>
                    <div className="field">
                      <label htmlFor="ext-version">版本号</label>
                      <input
                        id="ext-version"
                        className="input mono"
                        placeholder="1.0.0"
                        value={extVersion}
                        onChange={e => setExtVersion(e.target.value)}
                      />
                    </div>
                  </div>
                  <div className="field">
                    <label htmlFor="ext-sha256">SHA-256 校验摘要（可选，64 位十六进制）</label>
                    <input
                      id="ext-sha256"
                      className="input mono"
                      placeholder="留空则由后端验签后自动计算"
                      value={crxSha256}
                      onChange={e => setCrxSha256(e.target.value)}
                    />
                  </div>
                </>
              ) : (
                <>
                  <div className="field">
                    <label htmlFor="ext-store-url">Chrome Web Store 链接或 32 位扩展 ID</label>
                    <input
                      id="ext-store-url"
                      className="input mono"
                      placeholder="https://chromewebstore.google.com/detail/.../cjpalhdlnbpafiamejdnhcphjbkeiagm"
                      value={storeInput}
                      onChange={e => setStoreInput(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ext-name">扩展名称</label>
                    <input
                      id="ext-name"
                      className="input"
                      placeholder="例如：Bitwarden 密码管理"
                      value={extName}
                      onChange={e => setExtName(e.target.value)}
                    />
                  </div>
                </>
              )}

              <div className="field">
                <label htmlFor="ext-scope">分配作用域（环境分配优先覆盖账号全局）</label>
                <select
                  id="ext-scope"
                  className="select"
                  value={assignment}
                  onChange={e =>
                    setAssignment(e.target.value as "account_global" | "profile_specific")
                  }
                >
                  <option value="account_global">账号全局自动安装</option>
                  <option value="profile_specific">指定环境分配</option>
                </select>
              </div>

              {assignment === "profile_specific" && (
                <div className="field">
                  <label>选择目标环境</label>
                  <div className="profile-check-list" role="group" aria-label="目标环境列表">
                    {profiles.map(p => (
                      <label key={p.id} className="check-row">
                        <input
                          type="checkbox"
                          checked={selectedProfileIds.includes(p.id)}
                          onChange={() => toggleProfileId(p.id)}
                        />
                        <span>{p.name}</span>
                      </label>
                    ))}
                  </div>
                </div>
              )}

              <label className="check-row">
                <input
                  type="checkbox"
                  checked={autoUpgrade}
                  onChange={e => setAutoUpgrade(e.target.checked)}
                />
                <span>开启自动升级（默认关闭，需手动确认新版本权限）</span>
              </label>

              <div className="modal-foot">
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  onClick={() => setModal(null)}
                >
                  取消
                </button>
                <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>
                  {modal === "crx" ? "验证并上传" : "确认收藏"}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {scopeEditing && (
        <div className="modal-backdrop" role="presentation">
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="ext-scope-title"
            className="modal-dialog"
          >
            <div className="modal-head">
              <h2 id="ext-scope-title" className="card-title">
                调整分配范围 · {scopeEditing.name}
              </h2>
            </div>
            <form className="modal-body stack-md" onSubmit={e => void handleScopeSave(e)}>
              {modalError && (
                <div role="alert" className="error-banner">
                  <span>{modalError}</span>
                </div>
              )}
              <div className="field">
                <label htmlFor="edit-ext-scope">分配作用域</label>
                <select
                  id="edit-ext-scope"
                  className="select"
                  value={assignment}
                  onChange={e =>
                    setAssignment(e.target.value as "account_global" | "profile_specific")
                  }
                >
                  <option value="account_global">账号全局自动安装</option>
                  <option value="profile_specific">指定环境分配（覆盖全局）</option>
                </select>
              </div>
              {assignment === "profile_specific" && (
                <div className="field">
                  <label>选择目标环境</label>
                  <div className="profile-check-list" role="group" aria-label="目标环境列表">
                    {profiles.map(p => (
                      <label key={p.id} className="check-row">
                        <input
                          type="checkbox"
                          checked={selectedProfileIds.includes(p.id)}
                          onChange={() => toggleProfileId(p.id)}
                        />
                        <span>{p.name}</span>
                      </label>
                    ))}
                  </div>
                </div>
              )}
              <div className="modal-foot">
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  onClick={() => setScopeEditing(null)}
                >
                  取消
                </button>
                <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>
                  保存分配策略
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
      {stageTarget && (
        <div className="modal-backdrop" role="presentation">
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="ext-stage-title"
            className="modal-dialog"
          >
            <div className="modal-head">
              <h2 id="ext-stage-title" className="card-title">
                暂存扩展到环境 · {stageTarget.name}
              </h2>
            </div>
            <form className="modal-body stack-md" onSubmit={e => void handleStageSubmit(e)}>
              {modalError && (
                <div role="alert" className="error-banner">
                  <span>{modalError}</span>
                </div>
              )}
              <div className="field">
                <label htmlFor="stage-profile-id">选择目标环境</label>
                <select
                  id="stage-profile-id"
                  className="select"
                  value={stageProfileId}
                  onChange={e => setStageProfileId(e.target.value)}
                >
                  {profiles.map(p => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
                </select>
              </div>
              <div className="modal-foot">
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  disabled={staging}
                  onClick={() => setStageTarget(null)}
                >
                  取消
                </button>
                <button type="submit" className="btn btn-primary btn-sm" disabled={busy || staging}>
                  {staging ? "暂存中…" : "确认暂存"}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
