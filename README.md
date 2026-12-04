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
cargo build --locked --manifest-path desktop/daemon/Cargo.toml
cd desktop
pnpm dev
```

桌面端初次启动可以直接使用本地环境。在「账号与安全」或「设置与诊断」填写自建 HTTPS 地址，点击「测试连接」和「保存并连接」。使用私有 CA 的开发部署可在启动桌面端前通过 `VANTA_API_CA_CERT` 指定可信 PEM 根证书。Android 和 iOS 在登录前的连接界面填写服务器地址。

在「设置与诊断 → AI 工具授权（MCP）」勾选环境和权限，生成并复制配置至本机 AI 客户端。保持 Vanta 运行即可通过 stdio 查询环境、启动或关闭选中的环境及同步书签。配置内含本次授权密钥，变更权限后使用新生成的配置。[服务器隔离、MCP 工具和验收方案](docs/design/desktop-server-mcp.md)

## Git 标签打包

`Package Vanta` 在推送新 Git 标签时打包。将工作流提交到要打标签的版本，再运行 `git tag v0.1.0` 和 `git push origin v0.1.0`。构建成功后在 GitHub 的 **Actions → Package Vanta → 对应标签运行 → Artifacts** 下载。

| 平台 | 包和启动方式 |
| --- | --- |
| Windows x64 | 运行 `vanta-windows-x64-setup.exe`，安装后从开始菜单打开 Vanta。免安装版可解压 `vanta-windows-x64.zip`，双击 `Start Vanta.cmd`。两个包均含管理端、Daemon 和定制 Chromium。 |
| macOS arm64 | 打开 `vanta-macos-arm64.dmg`，把 `Vanta.app` 拖入「应用程序」。也可解压 `vanta-macos-arm64.zip`。应用内含管理端、Daemon 和定制 Chromium。 |
| Android arm64 | 安装 `vanta-android-arm64.apk` 和同签的 `vanta-chromium-arm64.apk`。`vanta-android-arm64.aab` 用于分发宿主管理端。 |

工作流使用自托管 runner。为 Windows x64、macOS arm64、Linux x64 各注册一台并加上 `vanta-release` 标签。每台 runner 的 `CHROMIUM_SRC` 指向 Vanta 工作区外的独立 Chromium `src` 目录，按[内核构建指南](docs/design/chromium-patch-guide.md#同步应用和升级)同步到项目固定提交并完成构建依赖安装。保留 `src/out/vanta-release` 可用于增量编译。更新固定提交时，同步各 runner 的源码和依赖。

- 所有 runner 需要 Python 3、Git 和 PATH 中的 `depot_tools` 工具。桌面 runner 还需要仓库要求的 Node.js、pnpm、Rust 与原生工具链。Windows 使用 Git Bash、Visual Studio 和 Windows SDK。安装 Inno Setup 6.3 或更高版本，并将 `ISCC.exe` 加入 Windows runner 的 PATH。
- Linux runner 的 `.gclient` 配置 `target_os = ['android']`。安装 JDK 17、Android SDK 36 和 Build Tools 36.0.0，设置 `ANDROID_HOME`、`ANDROID_NDK_HOME`，并执行 `rustup target add aarch64-linux-android`。
- 在 GitHub Actions Secrets 中配置 `VANTA_ANDROID_RELEASE_KEYSTORE_BASE64`（发布 keystore 的 Base64 内容）、`VANTA_ANDROID_RELEASE_KEY_ALIAS`、`VANTA_ANDROID_RELEASE_STORE_PASSWORD` 和 `VANTA_ANDROID_RELEASE_KEY_PASSWORD`。Android 宿主 `versionCode` 取该工作流运行编号，覆盖升级需沿用同一个签名证书。

Windows、macOS 产物用于试用，Windows 正式代码签名和 macOS Developer ID 签名、公证见 [T-406](docs/DEV_PLAN.md#phase-4--桌面-chromium-patch-队列)。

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

Electron 管理操作通过本机私有 IPC 与 Daemon 双向认证。macOS 使用用户私有目录的 Unix socket，Windows 使用限制当前 SID 的命名管道。管理请求携带工作区标识，Daemon 拒绝来自旧服务界面的请求。MCP 客户端使用单独签发的授权，仅能调用所选环境和权限对应的工具。[桌面宿主契约](docs/design/desktop-server-mcp.md#桌面宿主契约)

新会话从 [任务清单](docs/DEV_PLAN.md)、[进展记录](docs/PROGRESS.md) 和 [协作协议](AGENTS.md) 开始。产品指标在相应平台里程碑按实测验收。
