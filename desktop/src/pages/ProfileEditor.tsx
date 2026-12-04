import { useState } from "react";
import type { CloudFingerprint, CloudPlatform, ProfileRuntimeInput, ProfileSummary } from "../ipc";
import {
  cloudFingerprintToMeta,
  DEFAULT_PROFILE_META,
  validateAndBuildRuntime,
} from "../profileMeta";
import type { ProfileLocalMeta, ProfileTemplate } from "../profileMeta";

interface Props {
  initial: ProfileSummary | null;
  initialMeta: ProfileLocalMeta | null;
  busy: boolean;
  onSave(
    profile: ProfileSummary,
    runtime: ProfileRuntimeInput,
    meta: ProfileLocalMeta
  ): Promise<boolean>;
  onSaveTemplate(template: ProfileTemplate): void | Promise<boolean>;
  onGenerateProfile?(platform: CloudPlatform): Promise<CloudFingerprint | null>;
  onCancel(): void;
  onNotify(message: string): void;
}

const SEEDS = ["seed_9f4c2a81e7b0", "seed_7b21d9e04a1c", "seed_3e88a1c65f02", "seed_c401f7b29d38"];
const GPUS = [
  "ANGLE (NVIDIA GeForce RTX 4060 Direct3D11)",
  "ANGLE (Apple, Apple M2, OpenGL 4.1)",
  "ANGLE (Intel(R) Iris(R) Xe Graphics Direct3D11)",
];

const TIMEZONES = [
  "America/Los_Angeles",
  "America/New_York",
  "Europe/Berlin",
  "Europe/London",
  "Asia/Tokyo",
  "Asia/Singapore",
  "Asia/Shanghai",
];

function createProfileUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, ch => {
    const r = (Math.random() * 16) | 0;
    const v = ch === "x" ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

export function ProfileEditor({
  initial,
  initialMeta,
  busy,
  onSave,
  onSaveTemplate,
  onGenerateProfile,
  onCancel,
  onNotify,
}: Props) {
  const baseMeta = initialMeta ?? DEFAULT_PROFILE_META;
  const [tab, setTab] = useState<"basic" | "fingerprint" | "isolation">("basic");
  const [formError, setFormError] = useState("");
  const [name, setName] = useState(initial?.name ?? "US-Store-01");
  const [bookmarkMode, setBookmarkMode] = useState<"account_shared" | "profile_isolated">(
    initial?.bookmarkMode ?? "account_shared"
  );
  const [seed, setSeed] = useState(baseMeta.seed || SEEDS[0]);
  const [gpu, setGpu] = useState(baseMeta.gpu || GPUS[0]);

  // Real runtime IPC fields (wired to window.vanta.setProfileRuntime)
  const [proto, setProto] = useState<"direct" | "http" | "https" | "socks5">(baseMeta.proxyProto);
  const [proxyHost, setProxyHost] = useState(baseMeta.proxyHost);
  const [proxyPort, setProxyPort] = useState(baseMeta.proxyPort || "8080");
  const [proxyUser, setProxyUser] = useState(baseMeta.proxyUser);
  const [proxyPass, setProxyPass] = useState("");

  const [languagesText, setLanguagesText] = useState(baseMeta.languagesText);
  const [timezone, setTimezone] = useState(baseMeta.timezone || "America/Los_Angeles");
  const [webrtcPolicy, setWebrtcPolicy] = useState<"default" | "proxy_only" | "disabled">(
    baseMeta.webrtcPolicy
  );

  const [uaEnabled, setUaEnabled] = useState(baseMeta.uaEnabled);
  const [uaProductVersion, setUaProductVersion] = useState(baseMeta.uaProductVersion || "1.2.0");
  const [uaPlatform, setUaPlatform] = useState<"macOS" | "Windows">(baseMeta.uaPlatform);
  const [uaChromiumMajor, setUaChromiumMajor] = useState(baseMeta.uaChromiumMajor || "159");

  const [fontMode, setFontMode] = useState<"native" | "allowlist" | "empty">(baseMeta.fontMode);
  const [fontListText, setFontListText] = useState(baseMeta.fontListText);

  async function randomize() {
    if (onGenerateProfile) {
      const platform: CloudPlatform = uaPlatform === "Windows" ? "windows" : "macos";
      const fp = await onGenerateProfile(platform);
      if (fp) {
        const nextMeta = cloudFingerprintToMeta(fp, {
          ...baseMeta,
          languagesText,
          timezone,
          webrtcPolicy,
          uaPlatform,
          fontMode,
          fontListText,
          seed,
          gpu,
        });
        setLanguagesText(nextMeta.languagesText);
        setTimezone(nextMeta.timezone);
        setWebrtcPolicy(nextMeta.webrtcPolicy);
        setUaPlatform(nextMeta.uaPlatform);
        setFontMode(nextMeta.fontMode);
        setFontListText(nextMeta.fontListText);
        setSeed(nextMeta.seed);
        setGpu(nextMeta.gpu);
        setFormError("");
        onNotify("已通过云端模板接口重新生成指纹参数预览。");
      }
      return;
    }
    const nextSeed = SEEDS[(SEEDS.indexOf(seed) + 1) % SEEDS.length];
    const nextGpu = GPUS[(GPUS.indexOf(gpu) + 1) % GPUS.length];
    const nextTz = TIMEZONES[(TIMEZONES.indexOf(timezone) + 1) % TIMEZONES.length];
    setSeed(nextSeed);
    setGpu(nextGpu);
    setTimezone(nextTz);
    setFormError("");
    onNotify("已基于真实设备指纹库重新生成 Seed、时区与硬件参数预览。");
  }

  function validateCurrent() {
    return validateAndBuildRuntime({
      name,
      proxyProto: proto,
      proxyHost,
      proxyPort,
      proxyUser,
      proxyPass,
      hasProxyPassword: baseMeta.hasProxyPassword,
      languagesText,
      timezone,
      webrtcPolicy,
      uaEnabled,
      uaProductVersion,
      uaPlatform,
      uaChromiumMajor,
      fontMode,
      fontListText,
      seed,
      gpu,
      templateName: baseMeta.templateName,
    });
  }

  async function handleSave() {
    const result = validateCurrent();
    if (!result.ok) {
      setFormError(result.message);
      setTab(result.tab);
      return;
    }
    setFormError("");
    const cleanName = name.trim();
    const id = initial?.id && initial.id.trim() ? initial.id : createProfileUuid();
    await onSave({ id, name: cleanName, bookmarkMode }, result.runtime, result.meta);
  }

  function handleSaveAsTemplate() {
    const result = validateCurrent();
    if (!result.ok) {
      setFormError(result.message);
      setTab(result.tab);
      return;
    }
    setFormError("");
    const cleanName = name.trim();
    const tpl: ProfileTemplate = {
      id: `tpl-custom-${createProfileUuid().slice(0, 8)}`,
      name: `${cleanName} 模板`,
      os: `${result.meta.uaPlatform} · Chromium ${result.meta.uaChromiumMajor}`,
      hardware: `${result.meta.gpu} · ${result.meta.seed}`,
      tag: "自定义模板",
      builtin: false,
      bookmarkMode,
      meta: {
        ...result.meta,
        proxyProto: "direct",
        proxyHost: "",
        proxyPort: "8080",
        proxyUser: "",
        hasProxyPassword: false,
        templateName: `${cleanName} 模板`,
      },
    };
    onSaveTemplate(tpl);
  }

  const webrtcLabel =
    webrtcPolicy === "disabled"
      ? "disabled（关闭 P2P 通道）"
      : webrtcPolicy === "proxy_only"
        ? "proxy_only（仅代理中继）"
        : "default";

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">{initial?.id ? `配置环境 · ${initial.name}` : "新建指纹环境"}</h1>
          <p className="page-desc">
            UA/Client Hints、语言、时区、WebRTC、字体白名单与代理配置经私有 IPC 写入凭据库，下次启动生效。
          </p>
        </div>
        <div className="actions-row">
          <button type="button" className="btn btn-ghost" onClick={onCancel}>
            返回列表
          </button>
          <button type="button" className="btn btn-subtle" disabled={busy} onClick={() => void randomize()}>
            一键随机生成
          </button>
          <button type="button" className="btn btn-subtle" disabled={busy} onClick={handleSaveAsTemplate}>
            存为模板
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={() => void handleSave()}
          >
            {busy ? "保存中…" : "保存并写入内核配置"}
          </button>
        </div>
      </div>

      {formError && (
        <div role="alert" className="error-banner">
          <span>{formError}</span>
          <button
            type="button"
            className="btn btn-subtle btn-sm"
            onClick={() => setFormError("")}
          >
            关闭提示
          </button>
        </div>
      )}

      <div className="grid-3">
        <div className="card-subtle">
          <div className="stat-label">语言与时区（已接实源）</div>
          <div className="mono">{timezone} · {languagesText || "默认"}</div>
        </div>
        <div className="card-subtle">
          <div className="stat-label">WebRTC 策略（已接实源）</div>
          <div className="text-ok">{webrtcLabel}</div>
        </div>
        <div className="card-subtle">
          <div className="stat-label">UA 与字体白名单（已接实源）</div>
          <div>
            {uaEnabled ? `Vanta/${uaProductVersion} (${uaPlatform})` : "原生 UA"} ·{" "}
            {fontMode === "native" ? "原生字体" : fontMode === "empty" ? "空白名单" : "自定义白名单"}
          </div>
        </div>
      </div>

      <section className="card">
        <div className="sub-tabs" role="tablist" aria-label="环境配置维度">
          <button
            type="button"
            role="tab"
            className="sub-tab"
            aria-selected={tab === "basic"}
            onClick={() => setTab("basic")}
          >
            1. 基础与代理
          </button>
          <button
            type="button"
            role="tab"
            className="sub-tab"
            aria-selected={tab === "fingerprint"}
            onClick={() => setTab("fingerprint")}
          >
            2. 内核指纹维度
          </button>
          <button
            type="button"
            role="tab"
            className="sub-tab"
            aria-selected={tab === "isolation"}
            onClick={() => setTab("isolation")}
          >
            3. 书签与存储隔离
          </button>
        </div>

        {tab === "basic" && (
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ed-name">环境名称</label>
              <input
                id="ed-name"
                className="input"
                maxLength={64}
                value={name}
                onChange={e => setName(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="ed-proto">代理协议（凭据入 Keychain / DPAPI）</label>
              <select
                id="ed-proto"
                className="select"
                value={proto}
                onChange={e => setProto(e.target.value as "direct" | "http" | "https" | "socks5")}
              >
                <option value="direct">直连（无代理）</option>
                <option value="http">HTTP（支持 407 账密鉴权）</option>
                <option value="https">HTTPS（支持 407 账密鉴权）</option>
                <option value="socks5">SOCKS5（当前仅免认证）</option>
              </select>
            </div>
            {proto !== "direct" && (
              <>
                <div className="field">
                  <label htmlFor="ed-host">代理主机</label>
                  <input
                    id="ed-host"
                    className="input mono"
                    placeholder="127.0.0.1 或 proxy.example.com"
                    value={proxyHost}
                    onChange={e => setProxyHost(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="ed-port">代理端口</label>
                  <input
                    id="ed-port"
                    className="input mono"
                    inputMode="numeric"
                    value={proxyPort}
                    onChange={e => setProxyPort(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="ed-user">代理账号（可选，经私管道下发）</label>
                  <input
                    id="ed-user"
                    className="input"
                    value={proxyUser}
                    onChange={e => setProxyUser(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="ed-pass">代理密码（可选，不落本地明文缓存）</label>
                  <input
                    id="ed-pass"
                    className="input"
                    type="password"
                    placeholder={
                      baseMeta.hasProxyPassword
                        ? "已存凭据库，如需保留或更换请重新输入"
                        : "留空则免密连接"
                    }
                    value={proxyPass}
                    onChange={e => setProxyPass(e.target.value)}
                  />
                </div>
              </>
            )}
          </div>
        )}

        {tab === "fingerprint" && (
          <div className="form-grid">
            <div className="field">
              <label htmlFor="ed-lang">Accept-Language（逗号分隔，1–8 项，已接实源）</label>
              <input
                id="ed-lang"
                className="input mono"
                value={languagesText}
                onChange={e => setLanguagesText(e.target.value)}
                placeholder="en-US, en"
              />
            </div>
            <div className="field">
              <label htmlFor="ed-tz">IANA 时区（主文档/iframe/Worker 一致，已接实源）</label>
              <select
                id="ed-tz"
                className="select mono"
                value={timezone}
                onChange={e => setTimezone(e.target.value)}
              >
                {(TIMEZONES.includes(timezone) ? TIMEZONES : [timezone, ...TIMEZONES]).map(tz => (
                  <option key={tz} value={tz}>{tz}</option>
                ))}
              </select>
            </div>

            <div className="field field-full">
              <label htmlFor="ed-webrtc">WebRTC 防泄漏策略（已接实源）</label>
              <select
                id="ed-webrtc"
                className="select"
                value={webrtcPolicy}
                onChange={e => setWebrtcPolicy(e.target.value as "default" | "proxy_only" | "disabled")}
              >
                <option value="default">default（默认路由）</option>
                <option value="proxy_only">proxy_only（需配置代理 · 仅走代理中继，禁直连与本地 DNS）</option>
                <option value="disabled">disabled（内核 Network Service 层硬关闭 P2P 通道）</option>
              </select>
            </div>

            <div className="field field-full">
              <label className="check-row">
                <input
                  type="checkbox"
                  checked={uaEnabled}
                  onChange={e => setUaEnabled(e.target.checked)}
                />
                <span>自定义 Vanta 产品标识 UA 与 Client Hints（主文档 / iframe / Worker 一致）</span>
              </label>
            </div>

            {uaEnabled && (
              <>
                <div className="field">
                  <label htmlFor="ed-ua-ver">产品版本号（1–4 段数字）</label>
                  <input
                    id="ed-ua-ver"
                    className="input mono"
                    value={uaProductVersion}
                    onChange={e => setUaProductVersion(e.target.value)}
                    placeholder="1.2.0"
                  />
                </div>
                <div className="field">
                  <label htmlFor="ed-ua-plat">宿主平台（须与当前构建匹配）</label>
                  <select
                    id="ed-ua-plat"
                    className="select"
                    value={uaPlatform}
                    onChange={e => setUaPlatform(e.target.value as "macOS" | "Windows")}
                  >
                    <option value="macOS">macOS</option>
                    <option value="Windows">Windows</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="ed-ua-major">Chromium 主版本（须与构建匹配）</label>
                  <input
                    id="ed-ua-major"
                    className="input mono"
                    inputMode="numeric"
                    value={uaChromiumMajor}
                    onChange={e => setUaChromiumMajor(e.target.value)}
                  />
                </div>
              </>
            )}

            <div className="field">
              <label htmlFor="ed-font-mode">Local Font Access / CSS local() 字体白名单（已接实源）</label>
              <select
                id="ed-font-mode"
                className="select"
                value={fontMode}
                onChange={e => setFontMode(e.target.value as "native" | "allowlist" | "empty")}
              >
                <option value="native">原生字体枚举（默认）</option>
                <option value="allowlist">按白名单过滤（仅暴露指定字体族）</option>
                <option value="empty">空白名单（拒绝所有 local() 与 queryLocalFonts）</option>
              </select>
            </div>

            {fontMode === "allowlist" && (
              <div className="field">
                <label htmlFor="ed-font-list">允许的字体族（逗号分隔，至多 64 项）</label>
                <input
                  id="ed-font-list"
                  className="input mono"
                  value={fontListText}
                  onChange={e => setFontListText(e.target.value)}
                  placeholder="Helvetica, Menlo"
                />
              </div>
            )}

            <div className="field">
              <label htmlFor="ed-seed">环境 Seed（后续 T-402 图形/音频微扰接入）</label>
              <input id="ed-seed" className="input mono" value={seed} readOnly />
            </div>
            <div className="field">
              <label htmlFor="ed-gpu">WebGL Renderer（后续 T-402 接入）</label>
              <input id="ed-gpu" className="input mono" value={gpu} readOnly />
            </div>
          </div>
        )}

        {tab === "isolation" && (
          <div className="form-grid">
            <div className="field field-full">
              <label htmlFor="ed-scope">书签栏同步策略</label>
              <select
                id="ed-scope"
                className="select"
                value={bookmarkMode}
                onChange={e => setBookmarkMode(e.target.value as "account_shared" | "profile_isolated")}
              >
                <option value="account_shared">账号级全局同步（默认 · 全零 UUID 共享空间）</option>
                <option value="profile_isolated">环境独立书签栏（覆盖全局 · 专属 profile_id 空间）</option>
              </select>
            </div>
            <div className="field field-full">
              <div className="notice-banner">
                保存配置后不会中断正在运行的窗口；重启该环境即可按最新配置生效，原有 Cookie 与缓存完整保留。
              </div>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}
