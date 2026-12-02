interface Props {
  onNotify(message: string): void;
}

export function Proxies({ onNotify }: Props) {
  return (
    <div className="page-stack">
      <div className="page-head">
        <div>
          <h1 className="page-title">代理池管理</h1>
          <p className="page-desc">
            统一管理 HTTP / HTTPS / SOCKS5 节点，代理账密由服务端 KMS + AES-256-GCM 信封加密存储。
          </p>
        </div>
        <div className="actions-row">
          <button
            type="button"
            className="btn btn-subtle"
            onClick={() => onNotify("代理连通性与归属时区检测将在 T-302 / T-303 接入。")}
          >
            检测连通性
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => onNotify("代理节点写入接口将在 T-104 / T-303 接入。")}
          >
            + 添加代理节点
          </button>
        </div>
      </div>

      <section className="card card-flush">
        <div className="card-pad-head">
          <h2 className="card-title">已配置代理节点</h2>
          <span className="badge ok">KMS + AES-256-GCM</span>
        </div>
        <div className="empty-state">
          <p className="muted">
            当前尚未接入云端代理池。完成 T-104（代理信封加密）与 T-303（环境编辑）后，此处将展示已加密存储的代理节点与绑定环境数。
          </p>
        </div>
      </section>
    </div>
  );
}
