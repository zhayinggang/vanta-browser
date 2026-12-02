import { useState } from "react";

interface Props {
  onNotify(message: string): void;
}

interface ExtDraft {
  id: string;
  tag: string;
  name: string;
  scope: string;
  enabled: boolean;
  autoUpgrade: boolean;
}

const INITIAL_EXTENSIONS: ExtDraft[] = [
  { id: "ext-store", tag: "MV3", name: "Chrome Web Store 扩展收藏通道", scope: "账号全局自动安装", enabled: true, autoUpgrade: false },
  { id: "ext-private", tag: "CRX", name: "团队私有 .crx 扩展包分发", scope: "支持指定环境覆盖", enabled: true, autoUpgrade: false },
];

export function Extensions({ onNotify }: Props) {
  const [items, setItems] = useState(INITIAL_EXTENSIONS);

  function toggleField(id: string, field: "enabled" | "autoUpgrade") {
    setItems(prev => prev.map(item => (item.id === id ? { ...item, [field]: !item[field] } : item)));
  }

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">自建插件中心 (Manifest V3)</h1>
          <p className="page-desc">
            支持 Chrome 应用商店收藏、私有 .crx 签名包与离线解压目录；扩展数据随 Profile 物理隔离。
          </p>
        </div>
        <div className="actions-row">
          <button
            type="button"
            className="btn btn-subtle"
            onClick={() => onNotify("私有 .crx 上传与签名校验将在 T-109 / T-305 接入。")}
          >
            上传私有 .crx
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => onNotify("应用商店扩展收藏将在 T-305 接入。")}
          >
            从应用商店收藏
          </button>
        </div>
      </div>

      <div className="grid-2">
        {items.map(ext => (
          <article key={ext.id} className="card ext-card">
            <div className="ext-top">
              <div className="ext-meta">
                <div className="ext-icon" aria-hidden="true">{ext.tag}</div>
                <div>
                  <h2 className="card-title">{ext.name}</h2>
                  <div className="subtle-text">{ext.scope}</div>
                </div>
              </div>
              <button
                type="button"
                className="switch"
                role="switch"
                aria-checked={ext.enabled}
                aria-label={`启用 ${ext.name}`}
                onClick={() => toggleField(ext.id, "enabled")}
              />
            </div>
            <div className="ext-foot">
              <span className="badge">Manifest V3</span>
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => toggleField(ext.id, "autoUpgrade")}
              >
                自动升级：{ext.autoUpgrade ? "开" : "关（手动确认）"}
              </button>
            </div>
          </article>
        ))}
      </div>
    </div>
  );
}
