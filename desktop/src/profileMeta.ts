import { storageKey } from "./storage";
import type {
  CloudFingerprint,
  CloudPlatform,
  CloudProfileTemplate,
  ProfilePreferences,
  ProfileProxy,
  ProfileRuntimeInput,
  ProfileUserAgent,
} from "./ipc";

/** Non-sensitive profile metadata cached locally for editor prefill. Passwords are NEVER stored here. */
export interface ProfileLocalMeta {
  proxyProto: "direct" | "http" | "https" | "socks5";
  proxyHost: string;
  proxyPort: string;
  proxyUser: string;
  hasProxyPassword: boolean;
  languagesText: string;
  timezone: string;
  webrtcPolicy: "default" | "proxy_only" | "disabled";
  uaEnabled: boolean;
  uaProductVersion: string;
  uaPlatform: "macOS" | "Windows";
  uaChromiumMajor: string;
  fontMode: "native" | "allowlist" | "empty";
  fontListText: string;
  seed: string;
  gpu: string;
  templateName?: string;
}

export interface ProfileTemplate {
  id: string;
  name: string;
  os: string;
  hardware: string;
  tag: string;
  builtin?: boolean;
  cloud?: boolean;
  bookmarkMode: "account_shared" | "profile_isolated";
  meta: ProfileLocalMeta;
}

const PROFILE_META_KEY = "vanta.profileMeta.v1";
const CUSTOM_TEMPLATES_KEY = "vanta.customTemplates.v1";

export const DEFAULT_PROFILE_META: ProfileLocalMeta = {
  proxyProto: "direct",
  proxyHost: "",
  proxyPort: "8080",
  proxyUser: "",
  hasProxyPassword: false,
  languagesText: "en-US, en",
  timezone: "America/Los_Angeles",
  webrtcPolicy: "default",
  uaEnabled: false,
  uaProductVersion: "1.2.0",
  uaPlatform: "macOS",
  uaChromiumMajor: "159",
  fontMode: "native",
  fontListText: "Helvetica, Menlo",
  seed: "seed_9f4c2a81e7b0",
  gpu: "ANGLE (NVIDIA GeForce RTX 4060 Direct3D11)",
};

export const BUILTIN_TEMPLATES: ProfileTemplate[] = [
  {
    id: "tpl-us-win11",
    name: "北美桌面标准模板 (Win11)",
    os: "Windows 11 x64 · Chromium 159",
    hardware: "NVIDIA GeForce RTX 4060 · 1920x1080 @1.0x · 8核 16G",
    tag: "真实设备库",
    builtin: true,
    bookmarkMode: "account_shared",
    meta: {
      ...DEFAULT_PROFILE_META,
      languagesText: "en-US, en",
      timezone: "America/New_York",
      webrtcPolicy: "disabled",
      uaEnabled: true,
      uaProductVersion: "1.2.0",
      uaPlatform: "Windows",
      uaChromiumMajor: "159",
      fontMode: "allowlist",
      fontListText: "Arial, Segoe UI, Consolas",
      seed: "seed_9f4c2a81e7b0",
      gpu: "ANGLE (NVIDIA GeForce RTX 4060 Direct3D11)",
      templateName: "北美桌面标准模板 (Win11)",
    },
  },
  {
    id: "tpl-macos-m2",
    name: "Apple Silicon 工作站 (macOS)",
    os: "macOS 15 · Apple Silicon M2",
    hardware: "Apple M2 GPU · 1512x982 @2.0x · 8核 16G",
    tag: "真实设备库",
    builtin: true,
    bookmarkMode: "account_shared",
    meta: {
      ...DEFAULT_PROFILE_META,
      languagesText: "zh-CN, en-US, en",
      timezone: "Asia/Shanghai",
      webrtcPolicy: "disabled",
      uaEnabled: true,
      uaProductVersion: "1.2.0",
      uaPlatform: "macOS",
      uaChromiumMajor: "159",
      fontMode: "allowlist",
      fontListText: "Helvetica, Menlo, PingFang SC",
      seed: "seed_7b21d9e04a1c",
      gpu: "ANGLE (Apple, Apple M2, OpenGL 4.1)",
      templateName: "Apple Silicon 工作站 (macOS)",
    },
  },
  {
    id: "tpl-jp-office",
    name: "东京跨境办公模板 (macOS)",
    os: "macOS 15 · Chromium 159",
    hardware: "Apple M2 GPU · 1440x900 @2.0x · 8核 16G",
    tag: "真实设备库",
    builtin: true,
    bookmarkMode: "profile_isolated",
    meta: {
      ...DEFAULT_PROFILE_META,
      languagesText: "ja-JP, ja, en-US",
      timezone: "Asia/Tokyo",
      webrtcPolicy: "disabled",
      uaEnabled: false,
      uaPlatform: "macOS",
      uaChromiumMajor: "159",
      fontMode: "allowlist",
      fontListText: "Hiragino Sans, Helvetica, Menlo",
      seed: "seed_3e88a1c65f02",
      gpu: "ANGLE (Apple, Apple M2, OpenGL 4.1)",
      templateName: "东京跨境办公模板 (macOS)",
    },
  },
  {
    id: "tpl-eu-light",
    name: "欧洲轻量隔离模板 (Win11)",
    os: "Windows 11 x64 · Chromium 159",
    hardware: "Intel Iris Xe Graphics · 1366x768 @1.0x · 4核 8G",
    tag: "真实设备库",
    builtin: true,
    bookmarkMode: "profile_isolated",
    meta: {
      ...DEFAULT_PROFILE_META,
      languagesText: "de-DE, de, en-US",
      timezone: "Europe/Berlin",
      webrtcPolicy: "disabled",
      uaEnabled: false,
      uaPlatform: "Windows",
      uaChromiumMajor: "159",
      fontMode: "empty",
      fontListText: "",
      seed: "seed_c401f7b29d38",
      gpu: "ANGLE (Intel(R) Iris(R) Xe Graphics Direct3D11)",
      templateName: "欧洲轻量隔离模板 (Win11)",
    },
  },
];

export function loadProfileMetaMap(): Record<string, ProfileLocalMeta> {
  try {
    const raw = window.localStorage.getItem(storageKey(PROFILE_META_KEY));
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return parsed as Record<string, ProfileLocalMeta>;
      }
    }
  } catch {
    // Ignore storage parse error.
  }
  return {};
}

export function saveProfileMetaMap(map: Record<string, ProfileLocalMeta>): void {
  try {
    window.localStorage.setItem(storageKey(PROFILE_META_KEY), JSON.stringify(map));
  } catch {
    // Ignore storage write error.
  }
}

export function loadCustomTemplates(): ProfileTemplate[] {
  try {
    const raw = window.localStorage.getItem(storageKey(CUSTOM_TEMPLATES_KEY));
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) return parsed as ProfileTemplate[];
    }
  } catch {
    // Ignore storage parse error.
  }
  return [];
}

export function saveCustomTemplates(list: ProfileTemplate[]): void {
  try {
    window.localStorage.setItem(storageKey(CUSTOM_TEMPLATES_KEY), JSON.stringify(list));
  } catch {
    // Ignore storage write error.
  }
}

export function cloudFingerprintToMeta(
  fp: CloudFingerprint,
  base: ProfileLocalMeta = DEFAULT_PROFILE_META
): ProfileLocalMeta {
  const uaPlatform: "macOS" | "Windows" =
    fp.platform === "windows" ? "Windows" : "macOS";
  const languagesText = fp.languages?.length
    ? fp.languages.join(", ")
    : base.languagesText;
  const timezone = fp.timezone || base.timezone;
  const webrtcPolicy = fp.webrtc_policy ?? base.webrtcPolicy;
  let fontMode: "native" | "allowlist" | "empty" = base.fontMode;
  let fontListText = base.fontListText;
  if (Array.isArray(fp.font_families)) {
    if (fp.font_families.length === 0) {
      fontMode = "empty";
      fontListText = "";
    } else {
      fontMode = "allowlist";
      fontListText = fp.font_families.join(", ");
    }
  }
  return {
    ...base,
    languagesText,
    timezone,
    webrtcPolicy,
    uaPlatform,
    fontMode,
    fontListText,
    seed: fp.profile_seed || base.seed,
    gpu: fp.graphics?.webgl_renderer || base.gpu,
  };
}

export function cloudTemplateToProfileTemplate(tpl: CloudProfileTemplate): ProfileTemplate {
  const meta = cloudFingerprintToMeta(tpl.fingerprint, {
    ...DEFAULT_PROFILE_META,
    templateName: tpl.name,
  });
  const platformLabel =
    tpl.fingerprint.platform === "windows"
      ? "Windows"
      : tpl.fingerprint.platform === "android"
        ? "Android"
        : "macOS";
  const gpuLabel = tpl.fingerprint.graphics?.webgl_renderer || meta.gpu;
  const seedLabel = tpl.fingerprint.profile_seed || meta.seed;
  return {
    id: tpl.id,
    name: tpl.name,
    os: `${platformLabel} · 云端版本化模板`,
    hardware: `${gpuLabel} · ${seedLabel}`,
    tag: "云端模板",
    builtin: false,
    cloud: true,
    bookmarkMode: "account_shared",
    meta,
  };
}

export function metaToCloudFingerprint(
  meta: ProfileLocalMeta,
  runtime?: ProfileRuntimeInput
): CloudFingerprint {
  const platform: CloudPlatform = meta.uaPlatform === "Windows" ? "windows" : "macos";
  const fp: CloudFingerprint = {
    schema_version: 1,
    platform,
    webrtc_policy: runtime?.fingerprint?.webrtc_policy ?? meta.webrtcPolicy,
  };
  const langs =
    runtime?.fingerprint?.languages ??
    meta.languagesText
      .split(",")
      .map(s => s.trim())
      .filter(Boolean);
  if (langs.length > 0) fp.languages = langs;
  const tz = runtime?.fingerprint?.timezone ?? meta.timezone;
  if (tz) fp.timezone = tz;
  if (runtime?.fingerprint?.font_families !== undefined && runtime.fingerprint.font_families !== null) {
    fp.font_families = runtime.fingerprint.font_families;
  } else if (meta.fontMode === "empty") {
    fp.font_families = [];
  } else if (meta.fontMode === "allowlist") {
    const fonts = meta.fontListText
      .split(",")
      .map(s => s.trim())
      .filter(Boolean);
    if (fonts.length > 0) fp.font_families = fonts;
  }
  if (meta.seed) fp.profile_seed = meta.seed;
  if (meta.gpu) fp.graphics = { webgl_renderer: meta.gpu };
  return fp;
}

export interface ValidationResult {
  ok: true;
  runtime: ProfileRuntimeInput;
  meta: ProfileLocalMeta;
}

export interface ValidationError {
  ok: false;
  tab: "basic" | "fingerprint" | "isolation";
  message: string;
}

const LANG_TAG_RE = /^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*$/;
const PRODUCT_VER_RE = /^\d+(\.\d+){0,3}$/;
const CTRL_CHAR_RE = /[\u0000-\u001f\u007f]/;

export function validateAndBuildRuntime(input: {
  name: string;
  proxyProto: "direct" | "http" | "https" | "socks5";
  proxyHost: string;
  proxyPort: string;
  proxyUser: string;
  proxyPass: string;
  hasProxyPassword: boolean;
  languagesText: string;
  timezone: string;
  webrtcPolicy: "default" | "proxy_only" | "disabled";
  uaEnabled: boolean;
  uaProductVersion: string;
  uaPlatform: "macOS" | "Windows";
  uaChromiumMajor: string;
  fontMode: "native" | "allowlist" | "empty";
  fontListText: string;
  seed: string;
  gpu: string;
  templateName?: string;
}): ValidationResult | ValidationError {
  const cleanName = input.name.trim();
  if (!cleanName || cleanName.length > 64) {
    return { ok: false, tab: "basic", message: "请输入 1–64 个字符的环境名称。" };
  }

  let proxy: ProfileProxy | null = null;
  const host = input.proxyHost.trim();
  const user = input.proxyUser.trim();
  const pass = input.proxyPass;
  if (input.proxyProto !== "direct") {
    const port = Number.parseInt(input.proxyPort.trim(), 10);
    if (!host || /\s/.test(host) || host.includes("://")) {
      return {
        ok: false,
        tab: "basic",
        message: "请填写有效的代理主机名或 IP（不含协议前缀与空格）。",
      };
    }
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      return {
        ok: false,
        tab: "basic",
        message: "请填写有效的代理端口（1–65535），或将代理协议切回「直连」。",
      };
    }
    if (input.proxyProto === "socks5" && (user || pass)) {
      return {
        ok: false,
        tab: "basic",
        message: "带账密的 SOCKS5 代理当前暂不支持，请清除代理账密或改用 HTTP / HTTPS。",
      };
    }
    proxy = {
      scheme: input.proxyProto,
      host,
      port,
      username: user || null,
      password: pass || null,
    };
  }

  if (input.webrtcPolicy === "proxy_only" && !proxy) {
    return {
      ok: false,
      tab: "basic",
      message: "WebRTC「仅代理 (proxy_only)」模式必须先配置代理服务器。",
    };
  }

  const rawLangs = input.languagesText
    .split(",")
    .map(s => s.trim())
    .filter(Boolean);
  if (rawLangs.length > 8) {
    return {
      ok: false,
      tab: "fingerprint",
      message: "Accept-Language 最多支持 8 个语言标签。",
    };
  }
  for (const tag of rawLangs) {
    if (!LANG_TAG_RE.test(tag)) {
      return {
        ok: false,
        tab: "fingerprint",
        message: `语言标签「${tag}」格式无效，请使用如 en-US、zh-CN 的 BCP-47 标签。`,
      };
    }
  }

  const tz = input.timezone.trim();
  if (tz && (!tz.includes("/") || /\s/.test(tz))) {
    return {
      ok: false,
      tab: "fingerprint",
      message: "请选择有效的 IANA 时区名称（例如 Asia/Tokyo、America/Los_Angeles）。",
    };
  }

  let user_agent: ProfileUserAgent | null = null;
  if (input.uaEnabled) {
    const major = Number.parseInt(input.uaChromiumMajor.trim(), 10);
    const pv = input.uaProductVersion.trim();
    if (!PRODUCT_VER_RE.test(pv) || new TextEncoder().encode(pv).length > 32) {
      return {
        ok: false,
        tab: "fingerprint",
        message: "Vexel 产品版本号须为 1–4 段数字（如 1.2.0），且不超过 32 字节。",
      };
    }
    if (!Number.isInteger(major) || major < 1) {
      return {
        ok: false,
        tab: "fingerprint",
        message: "请填写有效的 Chromium 主版本号（如 159）。",
      };
    }
    user_agent = { product_version: pv, platform: input.uaPlatform, chromium_major: major };
  }

  let font_families: string[] | null = null;
  if (input.fontMode === "empty") {
    font_families = [];
  } else if (input.fontMode === "allowlist") {
    const fonts = input.fontListText
      .split(",")
      .map(s => s.trim())
      .filter(Boolean);
    if (fonts.length === 0) {
      return {
        ok: false,
        tab: "fingerprint",
        message: "字体白名单模式下请至少填写 1 个字体族名称，或切换为「空白名单」。",
      };
    }
    if (fonts.length > 64) {
      return {
        ok: false,
        tab: "fingerprint",
        message: "字体白名单最多支持 64 个字体族名称。",
      };
    }
    for (const font of fonts) {
      if (CTRL_CHAR_RE.test(font) || new TextEncoder().encode(font).length > 128) {
        return {
          ok: false,
          tab: "fingerprint",
          message: `字体名称「${font}」包含控制字符或超过 128 字节上限。`,
        };
      }
    }
    font_families = fonts;
  }

  const fingerprint: ProfilePreferences = {
    schema_version: 1,
    languages: rawLangs.length > 0 ? rawLangs : null,
    timezone: tz || null,
    webrtc_policy: input.webrtcPolicy,
    user_agent,
    font_families,
  };

  const meta: ProfileLocalMeta = {
    proxyProto: input.proxyProto,
    proxyHost: input.proxyProto === "direct" ? "" : host,
    proxyPort: input.proxyProto === "direct" ? "8080" : input.proxyPort.trim(),
    proxyUser: input.proxyProto === "direct" ? "" : user,
    hasProxyPassword: input.proxyProto !== "direct" && (Boolean(pass) || input.hasProxyPassword),
    languagesText: rawLangs.join(", "),
    timezone: tz || "America/Los_Angeles",
    webrtcPolicy: input.webrtcPolicy,
    uaEnabled: input.uaEnabled,
    uaProductVersion: input.uaProductVersion.trim() || "1.2.0",
    uaPlatform: input.uaPlatform,
    uaChromiumMajor: input.uaChromiumMajor.trim() || "159",
    fontMode: input.fontMode,
    fontListText: font_families ? font_families.join(", ") : input.fontListText,
    seed: input.seed,
    gpu: input.gpu,
    templateName: input.templateName,
  };

  return {
    ok: true,
    runtime: { fingerprint, proxy },
    meta,
  };
}
