# 桌面服务器与本地 MCP

桌面端复用 Rust Daemon 管理当前服务器、认证和浏览器进程。Electron 提供用户设置和授权入口，本机 AI 客户端通过 stdio 调用同一个 Daemon。这样 AI 取得的环境和运行状态与用户正在使用的桌面端一致。Android 和 iOS 已在登录前的连接页提供 HTTPS 地址输入。

## 服务器选择

登录页和设置页共用服务器表单。用户填写 HTTPS 服务源，可带端口或已有部署使用的 `/api/v1` 后缀。测试连接由 Daemon 匿名请求 `/healthz`，使用与业务客户端相同的证书和 TLS 策略。保存时再次探测。用户也可以选择仅本地使用。

Daemon 在用户私有 IPC 目录原子保存服务器选择。一个新安装默认进入本地模式。已有安装首次升级时把原目录绑定到升级时的有效服务源，继续读取原 SQLite、系统凭据和浏览器目录。环境变量 `VANTA_API_BASE_URL`、`VANTA_API_ORIGIN` 可为首次部署提供地址。用户选择优先。其他服务使用规范化地址的 SHA-256 作为目录名，各自持有数据库、缓存、环境和凭据命名空间。界面同样分开保存环境摘要、模板、书签选择和扩展缓存。

切换先验证地址并准备新宿主。成功持久化后关闭原环境、排空原 SDK 并切换。原服务的离线队列留在其目录。每次激活分配新的工作区标识，用来拒绝前一个界面提交的过期请求。保存失败时用户继续使用原服务。

原安装使用环境变量连接私有后端时，首次升级沿用该地址，以便把原数据目录绑定到正确的服务器。自签部署通过 `VANTA_API_CA_CERT` 提供可信 PEM 根证书。

## MCP 调用

在「设置与诊断」选择要共享的环境和权限，再生成 AI 客户端配置。配置由实际 Daemon 路径、`mcp` 子命令、IPC 目录和本次授权的随机密钥组成。把 JSON 加入支持 stdio 的本机 AI 客户端，保持 Vanta 运行。程序使用官方 Rust MCP SDK 处理协议，后台通过当前用户的私有 socket 或命名管道执行限定操作。

| 权限 | 工具 | 返回内容 |
| --- | --- | --- |
| 只读 | `list_profiles`、`profile_status`、`sync_status` | 被选中的环境摘要、运行状态、同步进度 |
| 可操作 | 只读工具及 `start_profile`、`stop_profile`、`sync_now` | 指定环境的操作结果 |

授权由 Daemon 在每次工具调用时核对，绑定本次服务、登录会话和选中的环境。重新授权、撤销、切换服务、登录状态变化或 Daemon 退出后，旧密钥失效。用户可在本地模式共享已有环境。书签内容、浏览器调试、代理凭据和服务器设置由桌面客户端管理。

同步遵循环境现有的书签设置。选择账号共享书签的环境时，`sync_now` 同步该账号的共享书签，选择独立书签的环境时只同步该环境。MCP 返回同步状态和计数。

### 桌面宿主契约

| `window.vanta` 方法 | 行为 |
| --- | --- |
| `getDesktopSettings()` | 返回当前服务源、渲染缓存分区、工作区标识、认证代数和当前授权摘要。 |
| `testServer(origin)` | 匿名检查证书及健康响应，返回当前设置。 |
| `setServer(origin)` | 保存并切换。传 `null` 进入本地模式。主进程在服务实际变化时重载可信页面。 |
| `setMcpAccess({access, profiles, authGeneration})` | `access` 为 `read`、`control` 或 `null`，环境为用户选择的 ID 和名称。签发时只在本次响应提供客户端配置，传 `null` 撤销。 |

受信管理操作复用双方认证的 IPC。preload 为文档内后续请求附加启动时的工作区标识。服务切换请求缺少该标识或标识过期时返回 `stale_workspace`。TLS 验证或健康检查失败返回 `connection_failed`。本地模式的账号认证请求返回 `server_required`。现有 Go API、SDK ABI 和 SQLite 表结构均可直接复用。

## 验收

1. 验证非法地址、证书失败、首次配置、重启恢复、切回本地以及 A/B 同 ID 的数据隔离和旧队列恢复。
2. 通过真实 stdio 客户端发现与调用工具，覆盖默认关闭、只读、可操作、环境越权、撤销、过期请求和重新授权。
3. 复跑桌面构建、Daemon 单元测试、Electron 协议与设置页交互测试。

仓库根执行 `make test-desktop-mcp`。已构建定制 Chromium 的机器可设置 `VANTA_BROWSER_BIN` 后运行 `python3 -B -u desktop/daemon/tests/server_mcp.py`，验证 AI 实际启停浏览器。原生账号回归使用 `python3 -B -u desktop/daemon/tests/cloud_integration.py` 并需要本地 Docker、Go 和 macOS Keychain。[MCP 传输规范](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports) · [官方 Rust SDK](https://docs.rs/rmcp/3.12.0/rmcp/)
