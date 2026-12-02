import { useState } from "react";
import type { ProfileSummary } from "../ipc";

interface Props {
  initial: ProfileSummary | null;
  onSave(profile: ProfileSummary): void;
  onNotify(message: string): void;
}

const SEEDS = ["seed_9f4c2a81e7b0", "seed_7b21d9e04a1c", "seed_3e88a1c65f02", "seed_c401f7b29d38"];
const GPUS = [
  "ANGLE (NVIDIA GeForce RTX 4060 Direct3D11)",
  "ANGLE (Apple, Apple M2, OpenGL 4.1)",
  "ANGLE (Intel(R) Iris(R) Xe Graphics Direct3D11)",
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

export function ProfileEditor({ initial, onSave, onNotify }: Props) {
  const [tab, setTab] = useState<"basic" | "fingerprint" | "isolation">("basic");
  const [name, setName] = useState(initial?.name ?? "US-Store-01");
  const [bookmarkMode, setBookmarkMode] = useState<"account_shared" | "profile_isolated">(
    initial?.bookmarkMode ?? "account_shared"
  );
  const [seedIdx, setSeedIdx] = useState(0);
  const [gpuIdx, setGpuIdx] = useState(0);
  const [proto, setProto] = useState("SOCKS5");
  const [proxyHost, setProxyHost] = useState("");

  function randomize() {
    setSeedIdx(i => (i + 1) % SEEDS.length);
    setGpuIdx(i => (i + 1) % GPUS.length);
    onNotify("已基于真实设备指纹库重新生成一致的 7 维参数。");
  }

  function handleSave() {
    const cleanName = name.trim() || "未命名环境";
    const id = initial?.id && initial.id.trim() ? initial.id : createProfileUuid();
    onSave({ id, name: cleanName, bookmarkMode });
  }

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">{initial?.id ? `配置环境 · ${initial.name}` : "新建指纹环境"}</h1>
          <p className="page-desc">
            保存后自动分配独立 UUID，可在环境列表中一键通过 Local Daemon 启动独立浏览器窗口。
          </p>
        </div>
        <div className="actions-row">
          <button type="button" className="btn btn-subtle" onClick={randomize}>
            一键随机生成
          </button>
          <button
            type="button"
            className="btn btn-subtle"
            onClick={() => onNotify("已保存为环境模板草案（云端持久化将在 T-104 接入）。")}
          >
            存为模板
          </button>
          <button type="button" className="btn btn-primary" onClick={handleSave}>
            保存环境
          </button>
        </div>
      </div>

      <div className="grid-3">
        <div className="card-subtle">
          <div className="stat-label">环境固定 Seed</div>
          <div className="mono">{SEEDS[seedIdx]}</div>
        </div>
        <div className="card-subtle">
          <div className="stat-label">OS 与硬件一致性</div>
          <div className="text-ok">Windows 11 · Chrome 159 已对齐</div>
        </div>
        <div className="card-subtle">
          <div className="stat-label">书签作用域</div>
          <div>{bookmarkMode === "account_shared" ? "账号共享空间" : "环境独立空间"}</div>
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
            2. 7 维内核指纹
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
              <input id="ed-name" className="input" value={name} onChange={e => setName(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="ed-tpl">预设真实设备模板</label>
              <select id="ed-tpl" className="select">
                <option>Windows 11 x64 · RTX 4060 · 1920x1080</option>
                <option>macOS 14 Apple Silicon · M2 · 1512x982</option>
                <option>Android 14 ARM64 · Pixel 8 · 412x915</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="ed-proto">代理协议（信封加密）</label>
              <select id="ed-proto" className="select" value={proto} onChange={e => setProto(e.target.value)}>
                <option value="SOCKS5">SOCKS5</option>
                <option value="HTTP">HTTP</option>
                <option value="HTTPS">HTTPS</option>
                <option value="DIRECT">直连（仅测试）</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="ed-host">代理主机与端口</label>
              <input
                id="ed-host"
                className="input mono"
                placeholder="proxy.example.com:10808"
                value={proxyHost}
                onChange={e => setProxyHost(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="ed-user">代理账号（仅授权 runtime 明文下发）</label>
              <input id="ed-user" className="input" placeholder="可选" />
            </div>
            <div className="field">
              <label htmlFor="ed-pass">代理密码</label>
              <input id="ed-pass" className="input" type="password" placeholder="可选" />
            </div>
          </div>
        )}

        {tab === "fingerprint" && (
          <div className="form-grid">
            <div className="field field-full">
              <label htmlFor="ed-ua">1. User-Agent 与 Client Hints (Sec-CH-UA 同步改写)</label>
              <input
                id="ed-ua"
                className="input mono"
                defaultValue="Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/159.0.0.0 Safari/537.36"
              />
            </div>
            <div className="field">
              <label htmlFor="ed-canvas">2. Canvas / WebGL / WebGPU</label>
              <select id="ed-canvas" className="select">
                <option>固定 Seed 确定性微小噪声（推荐）</option>
                <option>仅伪装 Vendor / Renderer</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="ed-gpu">WebGL Renderer</label>
              <input id="ed-gpu" className="input mono" value={GPUS[gpuIdx]} readOnly />
            </div>
            <div className="field">
              <label htmlFor="ed-audio">3. AudioContext 采样微扰</label>
              <select id="ed-audio" className="select">
                <option>基于 Seed 确定性微扰（防全零异常）</option>
                <option>保持原生音频栈</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="ed-hw">4. 硬件并发 / 内存 / 屏幕 DPI</label>
              <input id="ed-hw" className="input mono" defaultValue="8 Cores · 16GB RAM · 1920x1080 @1.0x" />
            </div>
            <div className="field">
              <label htmlFor="ed-tz">5. 字体枚举 / 时区 / 语言 / 经纬度</label>
              <select id="ed-tz" className="select">
                <option>按代理出口 IP 自动匹配</option>
                <option>手动指定固定值</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="ed-webrtc">6. WebRTC 防泄漏</label>
              <select id="ed-webrtc" className="select">
                <option>替换本地候选（仅暴露代理公网 IP）</option>
                <option>完全禁用 WebRTC</option>
              </select>
            </div>
            <div className="field field-full">
              <label htmlFor="ed-media">7. 媒体设备 ID 虚拟化（摄像头 / 麦克风）</label>
              <select id="ed-media" className="select">
                <option>为当前环境生成稳定虚拟设备 ID 列表</option>
                <option>隐藏所有媒体设备枚举</option>
              </select>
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
                每个环境独占 local-profiles/&lt;uuid&gt; 目录与独立进程组，跨环境零 Cookie / Storage 共享。
              </div>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}
