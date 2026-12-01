# Vanta Browser

自建账号、隔离浏览器环境与跨设备书签栏同步。桌面管理端采用 Electron + React + TypeScript，后端采用 Go/Gin，公共同步与离线存储放在 Rust SDK。桌面与 Android 规划复用定制 Chromium，iOS 使用 WebKit。

## 本地启动

需要 Go 1.25+、stable Rust/Cargo、C/C++ 编译器、Node.js 22.13+、pnpm 11.25、Python 3、OpenSSL、Docker Compose。Windows 上的 Make/shell 脚本使用兼容 POSIX 的开发终端。Go、Cargo、pnpm 的依赖由各自锁定文件记录。

```sh
cd desktop && pnpm install --frozen-lockfile && cd ..
test -f server/.env || (umask 077 && password=$(openssl rand -hex 32) && printf 'VANTA_PG_PASSWORD=%s\n' "$password" > server/.env)
make dev-infra
make dev-server
```

另开终端运行 `curl --cacert .local/tls/server.crt https://localhost:8443/healthz` 检查进程。首次初始化数据卷时 Compose 加载 `0001_init.sql`，并使用 `VANTA_PG_PASSWORD` 设置用户 `vanta` 的密码。密码从本地 `server/.env` 或进程环境读取。若继续使用已有数据卷，请配置该库的当前密码并按版本执行迁移。开发库名为 `vanta`，本地端口可用 `VANTA_PG_PORT`、`VANTA_REDIS_PORT` 覆盖。PostgreSQL 16 和 Redis 7 仅监听回环地址。`make stop-infra` 停止服务并保留数据卷。

```sh
cd desktop
pnpm dev
```

Electron 通过 preload → 主进程 → 用户私有 IPC 访问守护进程。Phase 0 提供登录表单（密码/验证码）、环境列表、书签状态、立即同步和退出清理选项。未连接守护进程时，界面显示连接错误。Go 健康路由可用，尚未注入的业务服务返回结构化 501，受保护端点无凭据时返回 401。真实会话签发、云同步、内核接线与签名发布分别按后续任务交付。

## 目录和契约

| 目录 | 内容 |
| --- | --- |
| docs/design/ | PostgreSQL 16 全量 DDL、OpenAPI 3.1、书签协议、SDK ABI、Chromium 补丁指南 |
| server/ | Gin 入口、四个领域的 handler/service/repo、账号隔离的 Hub、迁移和 Compose |
| core-sdk/ | Cargo workspace、五组 UniFFI trait、宿主回调、SQLite WAL/Outbox、C ABI 和测试 |
| desktop/ | Electron main/preload、本地 IPC 协议和 React 管理界面 |
| chromium-patches/ | 三层 series、平台 args.gn、固定提交同步/原子预检及 C++ smoke fixture |
| mobile/android/、mobile/ios/ | Kotlin/Swift 的 CoreHost 边界和绑定集成说明 |

原始 PRD 和 ADD PDF 由项目协作者另行提供，可存放在 `docs/` 下。Git 忽略这两份原稿。

## 验证

```sh
make check             # Go vet/test，Rust check/test + 真 C 调用，桌面类型/构建/测试，补丁及契约
make test-db           # 一次性 PostgreSQL 16，执行迁移、外键与字段注释断言
make bindings          # 从本机动态库生成 Kotlin 与 Swift 到 core-sdk/target/bindings/
```

单项入口为 `make test-server`、`make test-sdk`、`make test-desktop`、`make test-patches`、`make test-contracts`。云端监听由 VANTA_LISTEN、VANTA_TLS_CERT、VANTA_TLS_KEY 配置，TLS 最低版本 1.3。后续适配器通过 VANTA_DATABASE_URL、VANTA_REDIS_ADDR、VANTA_OBJECT_BUCKET 获取依赖地址。

本地 IPC 使用单次连接的 UTF-8 JSON 行。Daemon 在 Electron userData/ipc 私有目录持有 32 字节 daemon.key。macOS 使用同目录的 daemon.sock（0700 目录、0600 文件和套接字）。Windows 使用限定当前 SID 的管道与密钥 ACL，管道名后缀为该目录路径 SHA-256 的前 24 个十六进制字符。客户端发送 {hello:1,nonce}，daemon 返回 HMAC-SHA256(key, "vanta-daemon-v1:" + nonce) 的 hex proof，通过后才发 {id:nonce,request}。响应为 {id,ok,state} 或 {id,ok:false,error}，每帧至多 1 MiB，超时 5 秒。daemon 实现与原生对端校验归 T-301。UI 只接收显式投影的账号、环境与同步摘要。

新会话从 [任务清单](docs/DEV_PLAN.md)、[进展记录](docs/PROGRESS.md) 和 [协作协议](AGENTS.md) 开始。产品指标在相应平台里程碑按实测验收。
