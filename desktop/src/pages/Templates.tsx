import type { ProfileTemplate } from "../profileMeta";

interface Props {
  templates: ProfileTemplate[];
  onApplyTemplate(template: ProfileTemplate): void;
  onCloneTemplate(template: ProfileTemplate): void;
  onDeleteTemplate(id: string): void;
  onCreateCustom(): void;
}

export function Templates({
  templates,
  onApplyTemplate,
  onCloneTemplate,
  onDeleteTemplate,
  onCreateCustom,
}: Props) {
  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">指纹模板库</h1>
          <p className="page-desc">
            基于真实硬件分布的版本化环境模板，一键套用语言、时区、WebRTC、UA/Client Hints 与字体白名单。
          </p>
        </div>
        <button
          type="button"
          className="btn btn-primary"
          onClick={onCreateCustom}
        >
          + 新建模板
        </button>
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
                onClick={() => onApplyTemplate(tpl)}
              >
                以此创建环境
              </button>
              <button
                type="button"
                className="btn btn-subtle btn-sm"
                onClick={() => onCloneTemplate(tpl)}
              >
                克隆
              </button>
              {!tpl.builtin && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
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
