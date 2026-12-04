import { useState } from "react";
import type { CloudPlatform } from "../ipc";
import type { ProfileTemplate } from "../profileMeta";

interface Props {
  templates: ProfileTemplate[];
  signedIn: boolean;
  busy: boolean;
  onApplyTemplate(template: ProfileTemplate): void;
  onCloneTemplate(template: ProfileTemplate): void;
  onDeleteTemplate(id: string): void;
  onCreateCustom(): void;
  onGenerateCloudProfile?(platform: CloudPlatform): void;
  onRefreshTemplates?(): void;
}

export function Templates({
  templates,
  signedIn,
  busy,
  onApplyTemplate,
  onCloneTemplate,
  onDeleteTemplate,
  onCreateCustom,
  onGenerateCloudProfile,
  onRefreshTemplates,
}: Props) {
  const [platform, setPlatform] = useState<CloudPlatform>("macos");

  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">指纹模板库</h1>
          <p className="page-desc">
            基于真实硬件分布的版本化环境模板，一键套用语言、时区、WebRTC、UA/Client Hints 与字体白名单。
          </p>
        </div>
        <div className="actions-row">
          {signedIn && onRefreshTemplates && (
            <button
              type="button"
              className="btn btn-subtle"
              disabled={busy}
              onClick={onRefreshTemplates}
            >
              刷新云端模板
            </button>
          )}
          {signedIn && onGenerateCloudProfile && (
            <>
              <select
                className="select"
                aria-label="选择云端生成平台"
                value={platform}
                disabled={busy}
                onChange={e => setPlatform(e.target.value as CloudPlatform)}
              >
                <option value="macos">macOS</option>
                <option value="windows">Windows</option>
                <option value="android">Android</option>
              </select>
              <button
                type="button"
                className="btn btn-subtle"
                disabled={busy}
                onClick={() => onGenerateCloudProfile(platform)}
              >
                云端随机生成
              </button>
            </>
          )}
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={onCreateCustom}
          >
            + 新建模板
          </button>
        </div>
      </div>

      <div className="grid-2">
        {templates.map(tpl => (
          <article key={tpl.id} className="card stack-sm">
            <div className="row-between">
              <h2 className="card-title">{tpl.name}</h2>
              <span className={`badge ${tpl.builtin ? "accent" : "ok"}`}>{tpl.tag}</span>
            </div>
            <div className="subtle-text">{tpl.os}</div>
            <div className="subtle-text mono">{tpl.hardware}</div>
            <div className="subtle-text mono">
              {tpl.meta.timezone} · {tpl.meta.languagesText || "默认语言"} · WebRTC: {tpl.meta.webrtcPolicy}
            </div>
            <div className="actions-row">
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={busy}
                onClick={() => onApplyTemplate(tpl)}
              >
                以此创建环境
              </button>
              <button
                type="button"
                className="btn btn-subtle btn-sm"
                disabled={busy}
                onClick={() => onCloneTemplate(tpl)}
              >
                克隆
              </button>
              {!tpl.builtin && !tpl.cloud && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={busy}
                  onClick={() => onDeleteTemplate(tpl.id)}
                >
                  删除
                </button>
              )}
            </div>
          </article>
        ))}
      </div>
    </div>
  );
}
