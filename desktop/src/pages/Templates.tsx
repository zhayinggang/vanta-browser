interface Props {
  onApplyTemplate(templateName: string): void;
  onNotify(message: string): void;
}

const PRESETS = [
  {
    name: "北美桌面标准模板 (Win11)",
    os: "Windows 11 x64 · Chrome 132",
    hardware: "NVIDIA GeForce RTX 4060 · 1920x1080 @1.0x · 8核 16G",
    tag: "真实设备库",
  },
  {
    name: "Apple Silicon 工作站 (macOS)",
    os: "macOS 14 · Apple Silicon M2",
    hardware: "Apple M2 GPU · 1512x982 @2.0x · 8核 16G",
    tag: "真实设备库",
  },
  {
    name: "轻量办公终端 (Win11)",
    os: "Windows 11 x64 · Chrome 132",
    hardware: "Intel Iris Xe Graphics · 1366x768 @1.0x · 4核 8G",
    tag: "真实设备库",
  },
  {
    name: "移动端隔离模板 (Android)",
    os: "Android 14 ARM64 · Pixel 8",
    hardware: "Mali-G715 · 412x915 @2.6x · 触控",
    tag: "P1 移动端对齐",
  },
];

export function Templates({ onApplyTemplate, onNotify }: Props) {
  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">指纹模板库</h1>
          <p className="page-desc">
            基于真实硬件分布的版本化环境模板，确保 OS、显卡、DPI 与 Client Hints 逻辑自洽。
          </p>
        </div>
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => onApplyTemplate("自定义环境")}
        >
          + 新建模板
        </button>
      </div>

      <div className="grid-2">
        {PRESETS.map(tpl => (
          <article key={tpl.name} className="card stack-sm">
            <div className="row-between">
              <h2 className="card-title">{tpl.name}</h2>
              <span className="badge accent">{tpl.tag}</span>
            </div>
            <div className="subtle-text">{tpl.os}</div>
            <div className="subtle-text mono">{tpl.hardware}</div>
            <div className="actions-row">
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => onApplyTemplate(tpl.name)}
              >
                以此创建环境
              </button>
              <button
                type="button"
                className="btn btn-subtle btn-sm"
                onClick={() => onNotify(`已复制模板「${tpl.name}」参数。`)}
              >
                克隆
              </button>
            </div>
          </article>
        ))}
      </div>
    </div>
  );
}
