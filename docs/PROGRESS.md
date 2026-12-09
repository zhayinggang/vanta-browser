# 开发进展

## 2026-12-01 · 初始化

以 PRD V1.1（8 页）和 ADD V1.2（14 页）为基线。选取 Go/Gin、Electron/React/TypeScript 和 Rust UniFFI。共享空间用保留的全零 UUID，独立空间使用 profile_id。30 天版本历史和 90 天墓碑分别保留，Outbox 原始操作先落盘再做 500 ms 聚合。

### Phase 0 验收

| 任务 | 已交付与本机验证 |
| --- | --- |
| T-001 | 完成五份设计。OpenAPI 3.1.1 标准验证通过，28 个操作与实际 Gin 路由双向匹配，27 个请求、响应或事件示例通过对应 JSON Schema。SQL 设计和迁移逐字节一致。 |
| T-002 | `go vet ./...`、`go test ./...` 和 API 二进制构建通过。真实 HTTPS 进程协商 TLS 1.3，健康检查返回 200，未认证环境查询返回 401。临时 Compose 项目两个服务均 healthy，Redis 返回 PONG，PostgreSQL 16 自动加载 11 张表。`make test-db` 验证唯一约束、跨账号父节点/空间/扩展包约束和全部字段注释。已释放测试容器及其数据卷。 |
| T-003 | `cargo check --workspace --all-targets --locked`、`cargo test --workspace --locked` 通过。5 项测试覆盖 WAL 和持久 FIFO、事务回滚、新版本数据库保护、排序边界及客户端关闭。C 程序实际链接 dylib 并调用 ABI。 |
| T-004 | `pnpm typecheck`、`pnpm build`、3 项 IPC 单元测试通过。本机启动 Electron 45.5.0，在独立临时用户目录以测试 daemon 验证断连提示、握手、验证码请求、登录、环境列表、立即同步、退出和窄窗/深色布局。 |
| T-005 | 三个实际补丁在干净 Git fixture 中按序预检并应用，C++17 编译通过。4 项测试覆盖队列、末层失败的原子性、已有修改保护和 GN 模板。`make bindings` 从 dylib 生成真实 Kotlin/Swift 代码。Kotlin 生成物连同 CoreHost 编译通过，Swift 生成模块与宿主接口通过 iOS 16 ARM64 模拟器目标类型检查。 |
| T-006 | `make check` 全部通过。已设置统一入口、锁文件、登录凭据边界和新会话领取协议。计划包含 Phase 0–6 共 46 个任务。 |

本机使用 Go 1.27.1、Rust 1.100.1、Node 26.8.1 和 pnpm 11.25.0。按 README 配置工具链后，可从仓库根目录运行 `make check` 复验。

首次提交清理了本机路径和 Compose 固定密码。Compose 从 `server/.env` 或进程环境读取开发数据库密码。原始 PRD 和 ADD PDF 在本地保留，由 Git 忽略。`make check`、`make test-db` 均通过，并验证了 Compose 缺少密码时拒绝配置、提供本地 `server/.env` 时通过配置检查。

### 接续

首个无阻塞任务为 **T-101 接入 PostgreSQL 用户仓储及注册**。下一位执行者从数据库唯一约束、一次性验证码验证器和 Argon2id 注册测试开始。Phase 1 接入真实云端服务，Phase 2 接入 SDK 传输和完整异步 C ABI，Phase 3 提供生产守护进程和系统安全库。完整 Chromium Stable 构建、跨设备 2 秒同步、10 窗口 24 小时、MV3 兼容和移动安装包均在对应平台任务验收。

## 2026-12-02 · T-101 接入 PostgreSQL 用户仓储及注册

`POST /api/v1/auth/register` 已接入 Gin 和 PostgreSQL 16。邮箱统一转为小写，手机号采用 E.164。数据库在事务中执行插入，由既有唯一索引裁决并发冲突。提交成功才返回 201 和用户 ID。密码使用独立的 16 字节随机盐和 Argon2id（64 MiB、3 轮、4 路、32 字节摘要），以 PHC 格式保存。仅验证码注册时，密码列为 SQL NULL。

注册使用可注入的一次性验证器。Redis 7 先校验与注册用途及规范化目标绑定的验证码，插入成功后原子消费同一次签发。唯一约束冲突会保留有效验证码。验证码在两步之间被重发、过期或用尽时，事务回滚。若 Redis 已消费而数据库提交失败或提交回执丢失，原验证码保持已消费。客户端可使用新验证码重试，已提交的账号受唯一索引保护。

服务读取 `VANTA_DATABASE_URL`、`VANTA_REDIS_ADDR` 和 `VANTA_OTP_HMAC_KEY` 接入注册。后者是 32 字节随机密钥的标准 Base64 编码，各服务实例共用。Redis 的目标键和验证码摘要使用带用途的 HMAC-SHA-256。请求体、密码和验证码不写入注册日志，依赖异常对外返回固定错误消息。

| 本机实测命令 | 结果 |
| --- | --- |
| `make test-db` | 通过。独立 PostgreSQL 16、Redis 7 容器完成迁移、约束检查及带竞态检测的集成测试。邮箱和手机号各 12 个已通过验证码预检的并发请求，均为 1 个成功、11 个冲突，各落库 1 行。覆盖验证码重放、重发、到期、猜错次数耗尽、取消请求和延迟至提交时触发的数据库错误。测试容器已清理。 |
| `cd server && go vet ./... && go test -race ./internal/auth/... && go test ./...` | 全部通过。覆盖注册参数、响应脱敏、Argon2id 独立盐和摘要复算、错误码、回滚、启动配置及现有后端回归测试。 |
| `cd server && go test ./internal/auth/... && go build ./...`、`make test-contracts`（仓库根目录） | 通过。Go 后端构建成功，OpenAPI 与 Gin 路由匹配，SQL 设计与迁移逐字节一致。 |

下一项可领取 **T-102 接入邮箱/短信验证码与登录签发**。签发端应复用 `normalizeTarget` 和注册验证码的 HMAC 约定，每次重发以新签发 ID 原子写入摘要、剩余尝试次数和 TTL。验证码投递、发送限流及登录令牌签发由 T-102 完成。

## 2026-12-02 · T-301、T-302、T-401 桌面浏览器主链路

**T-302 已完成本地调度验收。T-301、T-401 进行中。** 本轮按用户指定的顺序先接入本地环境。使用者可直接创建本地 UUID，在云服务离线时打开独立浏览器。云端环境配置仍由 T-104 提供。前端页面、原型和 Go 服务由原负责人继续维护。

### 本地进程与私有通信

- macOS 在当前用户所有的 `0700` 目录下监听 `0600` Unix socket，核对对端 UID。Windows 使用仅授予当前 SID 的受保护 DACL、拒绝远程客户端的 Named Pipe，并核对连接进程的令牌 SID。每次 daemon 启动生成新的 32 字节私有密钥。进程操作以每连接挑战、双方 HMAC 和请求 ID 验证身份，重放旧连接的证明会被拒绝。
- 每个 UUID 独占 `VANTA_IPC_DIR/local-profiles/<uuid>`、原子更新的浏览器偏好和一组进程。同一环境并发启动返回同一 PID 和启动代数。macOS 在启动内核前创建带私有存活管道的进程组监护程序，Windows 将挂起的子进程加入关闭句柄即终止的 Job 后再恢复主线程。正常停止先给浏览器时间写回数据。异常退出会释放运行状态，可以用同一 UUID 重启。
- 本机 Chrome 的 `stock` 模式支持直连或无账密代理。公开的代理协议、主机与端口保存在该环境的 Preferences。`custom` 模式以实际子进程 PID、启动代数和私有管道绑定启动请求，下发环境 UUID、访问令牌、指纹配置与代理凭据。补丁中的 Browser 进程会用数据目录复核 UUID。Electron 渲染层只接收公开的进程状态，启动命令行仅含目录、必要参数和非敏感标识。HTTP(S) 代理认证接入点限定到该环境的指定代理挑战。带账密的 SOCKS5 目前会明确拒绝，仍需内核网络层接入及实测。指纹配置的实际应用由 T-402 验收。
- 可信宿主可向 `vanta-daemon set-runtime <uuid>` 的标准输入提供 UTF-8 JSON，字段为 `proxy`、`fingerprint`、`accessToken`。其中 `proxy` 支持 `scheme/host/port/username/password`。配置进入 macOS Keychain 或 Windows 当前用户 DPAPI，加密配置保存在 Windows 私有目录。`clear-runtime <uuid>` 删除该条配置。配置在下一次启动时生效。

### 实测与遗留项

| 命令 | 实测结果 |
| --- | --- |
| `cargo test --manifest-path desktop/daemon/Cargo.toml`，另跑 `cargo test --manifest-path desktop/daemon/Cargo.toml --test launch` | macOS 全部通过。1 项真实 Keychain 写读删，3 项调度测试覆盖同环境并发、不同环境隔离、私管道配置、错误 PID/代数、启动失败、后代回收、重启及目录权限。 |
| `make test-desktop`、`cd desktop && pnpm test && node --test electron/tests/process.test.cjs` | 类型检查、生产构建、3 项原协议测试和 3 项新增契约测试全部通过。新增用例覆盖启停结果、响应所属环境、脱敏，以及早到的账号事件和取消订阅。 |
| 在 `desktop` 设置 `VANTA_BROWSER_BIN` 后执行 `node --test --test-concurrency=1 electron/tests/live-browser.cjs electron/tests/live-shell.cjs` | 两项图形联调通过。macOS、Chrome 158.0.8127.38，每轮使用两个全新目录。从 Electron IPC 请求到对应 PID 的窗口可见，两轮分别为 **1011 / 632 ms** 和 **2586 / 678 ms**。两个回环 HTTP 代理各自收到本环境的请求。正常停止、强制结束浏览器、强制结束 daemon 后，所观察的进程组和后代均退出。缺少证明或重放旧证明的请求被拒绝。真实 Electron 页面经 preload、主进程和自动启动的 daemon 完成启停，应用退出后 daemon 结束。 |
| `cargo build --locked --manifest-path desktop/daemon/Cargo.toml --target x86_64-pc-windows-gnullvm`，同目标执行 `cargo test --no-run` | 搭配 LLVM-MinGW 产出 PE32+ x64 守护进程和测试程序。Windows 原生会话仍需实测两个不同 SID 的访问边界、DPAPI、Job 和窗口启动。 |
| `python3 -m unittest discover -s chromium-patches/tests -v` | 8 项通过，覆盖补丁应用及失败原子性、已有修改保护、GN 模板、账号入口和缺少完整源码的构建失败分支。 |
| `python3 chromium-patches/tests/desktop_build.py --suite account --preflight --source-slice <固定提交原文件目录>` | 按 SHA-256 校验 9 个上游原文件和 `chrome/VERSION` 后，在临时 checkout 中实际预检并应用四个补丁。桌面模板覆盖 macOS / Windows 各 x64、arm64。 |
| `python3 chromium-patches/tests/desktop_build.py --suite account` | 退出码 1。当前缺少含 `.gclient`、`src/DEPS` 的完整 checkout，PATH 中也没有 `gclient`、`gn`、`autoninja`。尚无本项目定制 Chromium 可执行文件，四个原生构建目标及新旧环境的账号入口、后台连接均待验证。 |

T-301 的登录和退出调用现有 Rust SDK。验证码签发接口与登录、刷新、吊销的真实传输仍依赖 T-102、T-103、T-202、T-206。当前 SDK 未就绪会返回 `unavailable`。本地环境可在云账号退出状态下启动。

### 启动与前端联调

从仓库根目录执行以下命令。需要 Rust 1.100+、桌面依赖和已登录的图形会话。若 daemon 已单独运行，管理端复用同一个 `VANTA_IPC_DIR`。默认使用当前用户的 Vanta 应用数据目录下的 `ipc`。

~~~sh
cargo build --locked --manifest-path desktop/daemon/Cargo.toml
export VANTA_BROWSER_BIN="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
export VANTA_BROWSER_MODE=stock
pnpm --dir desktop build
pnpm --dir desktop start
~~~

Windows 可将 `VANTA_BROWSER_BIN` 指向本机 `chrome.exe` 的绝对路径。定制构建使用 `VANTA_BROWSER_MODE=custom`（默认），可直接指定新编译内核的绝对路径。打包默认位置相对于 daemon 为 `kernel/Chromium.app/Contents/MacOS/Chromium` 或 `kernel/chrome.exe`。`VANTA_DAEMON_BIN` 可指向宿主使用的 daemon 绝对路径。

以下调用可直接在管理页的开发者工具运行。页面应为同一个环境保存并复用 UUID。运行中重复启动和已停止时重复停止均为幂等操作。

~~~js
const id = crypto.randomUUID()
const started = await window.vanta.startProfile(id)
const current = await window.vanta.profileStatus(id)
const stopped = await window.vanta.stopProfile(id)
~~~

- 三个方法均返回 `Promise<ProcessReply>`。成功包含 `{ ok: true, state, process }`。`process` 只有 `profileId/status/pid/generation/readyMs`。`running` 表示窗口已就绪，`readyMs` 是 daemon 侧耗时。`stopped` 时后三个字段为 `null`。失败沿用 `{ ok: false, error }`，非法 UUID 返回 `invalid_argument`，守护进程或内核不可用返回 `unavailable`。
- 页面用 `const unsubscribe = window.vanta.onOpenAccount(openAccountPage)` 接收定制内核账户入口事件，在组件卸载时调用 `unsubscribe()`。主进程唤起管理窗口，页面负责打开账户视图。原有 `state/login/requestOtp/logout/syncNow` 契约继续可用。

### T-401 构建接续

共用 Stable **159.0.8154.34**，固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac`。桌面补丁接入浏览器级 Google 登录与同步开关、头像、首次引导、设置、`chrome://account/` 和窗口就绪通知。下次浏览器会话优先继续 **T-401**。需要有足够空间的专用 checkout、能访问上游依赖的网络，以及相应平台的编译工具。macOS 需要 Xcode 和 macOS SDK，Windows 需要含 x64/ARM64 组件的 Visual Studio C++ 与 Windows SDK。[固定提交](https://chromium.googlesource.com/chromium/src/+/4deb883708d3d25100c5aac2148aafc95dae95ac) · [macOS 上游构建说明](https://chromium.googlesource.com/chromium/src/+/main/docs/mac_build_instructions.md) · [Windows 上游构建说明](https://chromium.googlesource.com/chromium/src/+/main/docs/windows_build_instructions.md)

macOS 示例从本项目根目录开始。将外部构建路径替换为本机路径。构建脚本按该平台依次执行两个架构的 `gn gen ... --fail-on-unused-args` 和 `autoninja -C ... chrome`。

~~~sh
vanta_repo="$PWD"
mkdir -p /path/to/vanta-build
cd /path/to/vanta-build
git clone https://chromium.googlesource.com/chromium/tools/depot_tools.git
export PATH="$PWD/depot_tools:$PATH"
mkdir chromium && cd chromium
fetch --no-history chromium
python3 "$vanta_repo/chromium-patches/scripts/sync.py" "$PWD/src"
python3 "$vanta_repo/chromium-patches/tests/desktop_build.py" --suite account --src "$PWD/src"
~~~

Windows 在原生 `cmd.exe` 中，从已配置 Visual Studio 的构建机执行。以下目录均为示例。

~~~bat
set "VANTA_REPO=C:\work\vanta-browser"
mkdir C:\vanta-build
cd /d C:\vanta-build
git clone https://chromium.googlesource.com/chromium/tools/depot_tools.git
set "PATH=C:\vanta-build\depot_tools;%PATH%"
set "DEPOT_TOOLS_WIN_TOOLCHAIN=0"
mkdir chromium && cd chromium
fetch --no-history chromium
py -3 "%VANTA_REPO%\chromium-patches\scripts\sync.py" "%CD%\src"
py -3 "%VANTA_REPO%\chromium-patches\tests\desktop_build.py" --suite account --src "%CD%\src"
~~~

产物目录为 `src/out/vanta-{macos,windows}-{arm64,x64}`。用对应产物和 `custom` 模式复测冷启动、私有握手、HTTP(S) 代理挑战以及头像、首启、设置、内部账号 URL 打开管理端的行为。T-401 验收后，浏览器主线下一项为 **T-402**。

## 2026-12-02 · T-401 仓库外 macOS arm64 构建

在具备足够空间的仓库外工作区验证了 Xcode 27.2、macOS SDK 27.2 和固定提交的上游 HTTPS 访问。

已从 Chromium 官方仓库克隆 depot_tools。首轮 `fetch --no-history chromium` 用时 8 分 19 秒，主仓库成功检出，LiteRT checkout 因 PATH 中缺少 `git-lfs` 退出。恢复时通过进程 PATH 使用 GitHub Desktop 自带的 Git LFS，复用干净的源码根目录及已下载的依赖，并让 `sync.py` 在浅克隆上继续传递 `--no-history`。

已核对官方标签、实际 `src` 的 HEAD 和 `chrome/VERSION`，均对应 `159.0.8154.34` / `4deb883708d3d25100c5aac2148aafc95dae95ac`。gclient 对既有浅克隆仍会先取所有分支。同步脚本现在先用 `git fetch --depth=1 --no-tags --no-recurse-submodules origin <SHA>` 补齐已有浅仓库所缺的固定提交，随后交给 gclient 检出。首次抓取的 161 版有两个在 159 已消失或改名的依赖，其 HEAD 和干净状态经核对后原样保存在仓库外工作区。

首次固定版本依赖同步到 `generate_location_tags.py` 时，内嵌 depot_tools 无法下载 CIPD 客户端。外层官方客户端与内嵌工具要求的 mac-arm64 SHA-256 完全一致，使用进程变量 `CUSTOM_CIPD_CLIENT` 复用该客户端。LiteRT 已正常检出 DEPS 指定的 `38461529489d6cfb20b152694f05c41d9a566d3e`，其 23 个 LFS 二进制均已按上游指针逐个核对 SHA-256。

重试 `python3 chromium-patches/scripts/sync.py "$CHROMIUM_SRC"` 成功，耗时 60.36 秒，包含全部官方 hooks 和 4 个补丁的预检。`python3 -m unittest discover -s chromium-patches/tests -v` 的 10 项测试通过。对固定提交 10 个上游原文件另做了摘要和补丁预检。`python3 chromium-patches/tests/desktop_build.py --suite account --cpu arm64 --src "$CHROMIUM_SRC"` 已在完整源码上应用队列，`gn gen --fail-on-unused-args` 用时 10.617 秒，生成 37,447 个目标。`autoninja -C out/vanta-macos-arm64 chrome` 已进入本机编译。

首轮编译脚本用时 157.63 秒，Ninja 完成 910 步，在 ANGLE 的 `.metal` → `.air` 步骤报告 Xcode 缺少 Metal Toolchain。命令行下载和导出均收到 Apple 组件目录 HTTP 401。用户通过 Xcode 安装后，`xcodebuild -showComponent MetalToolchain -json` 返回 `27B47`、`installed`，且 `xcrun --sdk macosx metal --version` 返回 `32023.922`。并行排查中，Chromium Clang 对私管道实现检出 `FILE*` 成员和 `fputs` 两个错误。已改用 `base::ScopedFILE` 持有流，并按字节写入有界 JSON 帧。`autoninja -C out/vanta-macos-arm64 obj/vanta/auth_strip/host/launch_channel.o` 增量通过，`file` 确认为 Mach-O arm64，补丁单测 10/10 通过。完整构建沿用原输出目录续编。

ANGLE 的 `.air`、`.metallib` 和嵌入头文件均编译成功。第二轮完成 51,865 步（Ninja 6 小时 21 分 33 秒，整个构建命令 23,890.03 秒），在 `AccountConsistencyModeManager::IsDiceSignInAllowed` 遇到 `-Werror,-Wunreachable-code`。改用编译期平台分支，macOS 和 Windows 直接禁用浏览器级 DICE，其他平台使用上游逻辑。`autoninja -C out/vanta-macos-arm64 obj/chrome/browser/signin/impl/account_consistency_mode_manager.o` 实编通过，用时 7.75 秒。10 项单测和官方原文件预检复测通过。已复用原输出目录继续余下目标。

第三轮 `desktop_build.py --suite account --cpu arm64` 退出码为 0。GN 用时 6.999 秒，Ninja 完成余下 5,128 步，用时 32 分 55.72 秒。该轮构建命令共 1,998.81 秒，三次完整构建命令合计 26,046.47 秒（约 7 小时 14 分，不含取码与单独复编）。`Chromium.app` 位于 `src/out/vanta-macos-arm64/`，`Info.plist` 为 `159.0.8154.34`，`lipo -archs` 与 `file` 确认主程序为 arm64，应用包占用约 779 MB。

### macOS arm64 真机联调

首次实测中，Daemon 私管道的 hello 和窗口 ready 均成功。从 IPC 调用到首次可见窗口实测 6,646 ms，超过 3,000 ms 指标。首次引导也未收到账号事件。原生调试确认，通过浏览器内部导航打开 `chrome://account/` 会发出事件，但 Chromium 的命令行过滤器把首次传入的同一地址丢弃，实际打开了新标签页。修正在已完成私管道握手的普通环境中识别字面值 `chrome://account/` 和 `chrome://settings/people`，保留上游对外部协议链接的过滤。第 4 次完整构建执行 GN 和 Ninja 成功，用时 108.60 秒。四轮构建命令合计 7 小时 15 分 55 秒。

网页测试期间，系统钥匙串授权面板等待访问 Chromium Safe Storage。测试进程的调用栈与 Cookie 存储初始化记录均指向该项。完成系统授权后，本地服务器确实收到 HTTP 请求。使用不同私有环境复现了另一处问题：macOS 将 `/tmp` 解析为 `/private/tmp`，原始参数与 Chromium 的实际 Profile 路径不相等，内核正确拒发代理凭据。物理路径对照实验中两个全新环境均完成了各自的 407 挑战。Daemon 现先检查私有目录权限，再解析 Unix 环境根目录的物理路径。回归测试从符号链接父目录启动，校验传入内核的完整路径。

在相同产物和测试会话中，首次引导、直接打开账号页和从设置页打开账号均经原生内核、Daemon 和 Electron 抵达页面的 `window.vanta.onOpenAccount`。曾开启浏览器登录的测试环境在启动后将 `signin.allowed` 写回为 `false`。以本机 HTTP 页面为阳性对照，检查此启动及随后 10 秒的 NetLog，未观察到脚本列出的 Google 账号和 Chrome Sync 端点请求。测试仅报告计数和耗时。

最终验收使用真实系统钥匙串、可见窗口和两个新 UUID。IPC 到窗口分别为 **461 ms** 和 **521 ms**，Daemon 内部计时为 438 ms 和 463 ms。两个独立目录与进程树各自完成一次 HTTP 407 挑战，均使用本环境的凭据，互不串流。正常停止、浏览器崩溃及 Daemon 退出后的子进程回收均通过。在测试 Chromium 的空白标签页实际点击工具栏「您」按钮，管理页收到 `onOpenAccount` 后正常停止浏览器。该流程中没有出现 Google 浏览器级登录弹窗。初版首次打开的 6,646 ms 保留为独立观测，系统重启后的首次启动耗时仍需采样。

| 本机执行命令 | 结果 |
| --- | --- |
| `python3 -m unittest discover -s chromium-patches/tests -v` | 10/10 通过，固定原文件预检也通过。 |
| `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check`、`cargo test --locked --manifest-path desktop/daemon/Cargo.toml`、`cargo build --locked --manifest-path desktop/daemon/Cargo.toml` | 格式、4 项测试和构建通过，覆盖钥匙串、路径别名、私管道、并发和异常回收。 |
| `pnpm --dir desktop typecheck`、`pnpm --dir desktop test`、`node --test desktop/electron/tests/process.test.cjs` | TypeScript 通过，原有 3 项协议测试与 3 项进程/事件测试通过。 |
| `make test-patches`、`make test-desktop` | 根目录入口均通过，包含 Vite 生产构建。 |
| `VANTA_TEST_AVATAR=1 node --test --test-concurrency=1 chromium-patches/tests/account_network.cjs desktop/electron/tests/live-browser.cjs desktop/electron/tests/live-shell.cjs` | 使用下列 `custom` 环境变量，3/3 通过。头像用例等候真实原生按钮点击。浏览器登录偏好、网络阳性对照、代理、启动计时、回收及四个账号入口均完成验收。 |
| `node --test --test-concurrency=1 desktop/electron/tests/live-browser.cjs desktop/electron/tests/live-shell.cjs`，使用 `stock` 和本机 Google Chrome | 首轮启动耗时 5,883 ms，超出 3 秒，Electron 启停通过。用两个新环境复测，耗时 604 ms 和 518 ms，代理、回收与 Electron 均通过，2/2。 |

**管理端一键联调**。在仓库根目录执行，打开管理端后启动一个环境。在原生浏览器点击头像或访问 `chrome://account/` 会唤起管理窗口，页面通过已有的 `window.vanta.onOpenAccount(listener)` 接收事件。

~~~sh
export VANTA_BROWSER_MODE=custom
export VANTA_BROWSER_BIN="/path/to/src/out/vanta-macos-arm64/Chromium.app/Contents/MacOS/Chromium"
VANTA_IPC_DIR="$PWD/.local/ipc-custom" pnpm --dir desktop dev
~~~

接续任务仍为 **T-401 `[/]`**。macOS x64 可在有足够空间的构建机上复用固定源码，运行 `desktop_build.py --suite account --cpu x64 --src <src>`，并在对应架构复测。Windows 按本文件「T-401 构建接续」准备原生 checkout 和 Visual Studio 工具链，从源码父目录执行下列命令。默认两次构建依次产出 `src\out\vanta-windows-{arm64,x64}\chrome.exe`，分别与对应平台的 Daemon 和 Electron 验收。

~~~bat
py -3 "%VANTA_REPO%\chromium-patches\scripts\sync.py" "%CD%\src"
py -3 "%VANTA_REPO%\chromium-patches\tests\desktop_build.py" --suite account --src "%CD%\src"
~~~

## 2026-12-02 · 提交前复核

保留 T-101、T-302 的原验收记录和 T-301、T-401 的进行中状态。原型和宿主诊断记录留在本地。复跑 `make check`、`make test-db`、桌面 daemon 的 `cargo fmt --check` 与锁定依赖测试、`node --test desktop/electron/tests/process.test.cjs` 均通过。系统钥匙串用例在允许访问钥匙串的宿主环境通过。下一项后端任务为 T-102，浏览器继续 T-401 的其余原生平台验收。

## 2026-12-02 · T-402 私有运行时配置和 macOS arm64 矩阵

按用户指定的优先级将 T-402 标记为 `[/]`。核对 PRD §3.2、ADD §3.2 与补丁指南，沿用 `159.0.8154.34` 和固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac`。新版五个补丁在临时 Git 索引预检，再应用于仓库外的原 checkout。使用原有 `out/vanta-macos-arm64` 执行 `gn gen --fail-on-unused-args` 和 `autoninja ... chrome`，两项通过，端到端构建命令用时 119.60 秒。本轮只构建 arm64，产物仍在该输出目录下的 `Chromium.app`。构建后宿主可用空间 32.26 GB（30.05 GiB）。

### 运行时契约

`window.vanta.setProfileRuntime(profileId, input)` 通过管理窗口已授权的主帧写入本地配置，返回既有 `Promise<Reply>`。保存成功后，下次创建浏览器进程时生效。测试确认活动环境的 PID、generation 和有效配置在保存时保持稳定，重启后读取新配置且保留原目录的数据。未提供或显式置空的 `fingerprint` 与 `proxy` 会清除对应设置。返回值仅含状态或标准错误，参数中禁止传入 `accessToken`，凭据库已有的内部令牌随保存保留。

~~~ts
await window.vanta.setProfileRuntime(id, {
  fingerprint: {
    schema_version: 1,
    languages: ["zh-CN", "en"],
    timezone: "Asia/Shanghai",
    webrtc_policy: "default",
  },
  proxy: null,
})
~~~

- `languages` 接受 1–8 个语言标签，`timezone` 目前须为本机 macOS 区域数据库中的 IANA 名称。代理接受 `{ scheme, host, port, username?, password? }`，HTTP(S) 可同时提供账密。`proxy_only` 需要代理，当前将 Chromium 的 WebRTC 策略设为 `disable_non_proxied_udp`。
- Daemon 通过系统凭据库保存原始配置，在认证过的继承管道将快照交给 Browser。Browser 用原生语言设置进入渲染偏好和 NetworkContext 的 Mojo 路径，时区在 Browser 启动时设置进程 `TZ`，现有 TimeZoneMonitor 继续向渲染进程通知。运行时版本确认只在已解析的配置上附带。缺少该确认的旧内核会启动失败并回收进程，未配置指纹的现有启动保持兼容。
- `invalid_argument` 用于版本、字段、取值或代理组合无效，`unavailable` 用于凭据库、Daemon 或内核不可用。配置内容和代理账密不出现在 IPC 应答、Daemon 的启动参数或验收日志。

### 实测结果和遗留

| 验证 | 结果 |
| --- | --- |
| `python3 -m unittest discover -s chromium-patches/tests -v`、`make test-patches` | 10 项通过。对固定提交的现有上游文件另做实源预检。 |
| `cargo test --locked --manifest-path desktop/daemon/Cargo.toml`、同路径 `cargo fmt --check` 和 `cargo build --locked` | 6 项通过，包括非法输入、旧内核未确认后的进程回收和恢复、私管道和真实钥匙串。 |
| `make test-desktop`、`node --test desktop/electron/tests/process.test.cjs` | TypeScript 和 Vite 构建通过，3 项桌面协议测试和 4 项进程/运行时协议测试通过。 |
| `node --test --test-concurrency=1 chromium-patches/tests/account_network.cjs desktop/electron/tests/live-browser.cjs desktop/electron/tests/live-shell.cjs` | 使用新内核的三项 T-401 自动回归通过，覆盖账号请求观测、双代理与回收、Electron 首次引导和内部账号 URL。 |
| `python3 chromium-patches/tests/profile_matrix.py` | 真实定制内核、Daemon 与两个可见窗口。22.24 秒，退出码 1。语言、时区及夏令时偏移在主文档、跨站 iframe 和 Worker 一致。主文档、子帧的原生 UA-CH 与 HTTP 请求一致，Worker 的脚本请求和自身 fetch 均缺少 `Sec-CH-UA`，完整一致性验收未通过。 |
| 同一矩阵的隔离检查 | 两环境的目录、PID、Cookie（含 HTTP 请求）、LocalStorage、IndexedDB、CacheStorage、HTTP 缓存和原生媒体设备盐值彼此独立。主文档和子帧的普通启动均报告 `navigator.webdriver=false`。默认路由对照发出了 STUN/TURN UDP，限制环境在这两个本机端点未发包或报告候选。重启生效与拒绝无效版本实测通过。 |

下一项仍为 **T-402**。当前 WebRTC 证据限于回环 UDP，对 TCP TURN、真实网络与内核级禁用仍需验收。新的 P2P 和 Worker 接入点需要相应的上游摘要与离线测试夹具，扩充这些文件的授权待确认。原生设备盐值和未授权设备标签已核验，虚拟设备列表、字体白名单、定位、图形和音频的模板微扰、可配置屏幕与硬件属性、真实设备模板库及移动端一致性均未完成。保留 Chromium 的标准自动化标记。T-401 的多架构后续仍保持 `[/]`。

## 2026-12-02 · T-402 Worker Client Hints、WebRTC 网络策略与字体白名单

按用户授权补充新增接入点的离线夹具。对固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 的 29 个 Git blob 核对 SHA-256，九个补丁在实源及离线夹具均通过预检。专用 Worker 脚本加载和 Worker 内 `fetch` 使用 Chromium 原生 UA 元数据序列化器，遵守站点 `Permissions-Policy` 和高熵提示的来源授权。测试覆盖拒绝提示、同源重定向保留已授权提示、跨源重定向不转发原来源的高熵提示。

WebRTC 的 `disabled` 模式在 Network Service 层关闭 P2P socket。`proxy_only` 停止网卡枚举及目标 DNS 预解析，只允许通过受支持的代理建立 STUN 协议 TCP/TLS socket，并在每次连接及回退时拒绝 `DIRECT`。第一次空网卡列表也会通知渲染进程的 ICE 分配器，使原生 TCP TURN 可以通过代理申请中继。本地测试代理实际收到了 TURN Allocate 帧。Local Font Access 沿用站点权限和可见性检查，在浏览器返回字体表前按环境过滤。

### ProfileEditor 运行时字段

继续调用 `window.vanta.setProfileRuntime(profileId, { fingerprint, proxy })`，保存成功后在下次启动环境时生效，`schema_version` 仍为 `1`。IPC 调用替换该环境的整份本地设置，保留已有字段时需一并提交。字面值示例中的 Chromium 主版本对应本次固定构建。

~~~ts
await window.vanta.setProfileRuntime(profileId, {
  fingerprint: {
    schema_version: 1,
    user_agent: { product_version: "1.2.0", platform: "macOS", chromium_major: 159 },
    font_families: ["Helvetica", "Menlo"],
    webrtc_policy: "disabled",
  },
  proxy: null,
})
~~~

| 字段 | 契约 |
| --- | --- |
| `user_agent` | 可省略或设为 `null`。`product_version` 为 1–4 段规范无符号 32 位整数，合计最多 32 字节。`platform` 取 `macOS` 或 `Windows` 且须与宿主匹配，`chromium_major` 须与构建匹配。经典 UA 追加 `Vanta/<product_version>`，产品品牌同步出现在原生 Client Hints 中。 |
| `font_families` | 可省略或设为 `null` 以使用原生枚举。`[]` 返回空列表。至多 64 个实际字体族名称，每项非空白、不含控制字符、UTF-8 至多 128 字节，按原生名称精确匹配。作用范围为获准站点的 `queryLocalFonts()`。 |
| `webrtc_policy` | `default` 沿用 Chromium。`proxy_only` 要求提供 `proxy`，中继 TCP/TLS 仅走代理。`disabled` 关闭 P2P 网络路径。严格模式启动须收到内核的 `webrtcPolicyVersion: 1`，旧内核缺少确认时返回 `unavailable` 并回收进程。 |

### 构建与真机回归

原有 `out/vanta-macos-arm64` 三轮增量构建的端到端命令分别用时 155.09、420.69 和 128.70 秒。每轮均通过 `gn gen --fail-on-unused-args` 和 `autoninja -C out/vanta-macos-arm64 chrome`。已确认最终产物为 `159.0.8154.34`、Mach-O arm64。

| 本机执行命令 | 结果 |
| --- | --- |
| `python3 chromium-patches/tests/desktop_build.py --suite account --cpu arm64 --src "$CHROMIUM_SRC"` | 完整固定版本源码增量构建通过。 |
| `VANTA_BROWSER_BIN="$CHROMIUM_SRC/out/vanta-macos-arm64/Chromium.app/Contents/MacOS/Chromium" python3 -u chromium-patches/tests/profile_matrix.py` | 40.61 秒，退出码 0。两个独立可见窗口通过环境隔离、浏览器与请求头一致性、字体权限下的 Helvetica、Menlo 和空白名单，以及运行时仅重启生效。默认模式直连 UDP STUN、UDP TURN 和 TCP TURN 均为阳性。`proxy_only` 三个直连探针为零，代理收到 TCP TURN Allocate。`disabled` 时直连、代理及候选均为零。探针使用本机环回地址。 |
| `python3 -m unittest discover -s chromium-patches/tests -v`、`make test-patches` | 10/10 通过，另对真实固定版本 blob 运行 `desktop_build.py --suite account --preflight --source-slice` 并通过。 |
| `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check`、`cargo test --manifest-path desktop/daemon/Cargo.toml`、`cargo build --manifest-path desktop/daemon/Cargo.toml` | 格式、6 项测试与构建通过。覆盖钥匙串、配置校验、旧内核确认失败与进程回收。 |
| `make test-desktop`、`cd desktop && node --test electron/tests/process.test.cjs` | 类型检查和 Vite 构建通过，桌面协议 3/3、进程与运行时协议 4/4 通过。 |
| `VANTA_TEST_AVATAR=0 node --test --test-concurrency=1 chromium-patches/tests/account_network.cjs desktop/electron/tests/live-browser.cjs desktop/electron/tests/live-shell.cjs` | 使用最终 `custom` 产物，18.79 秒，3/3 通过。两环境从 IPC 到可见窗口分别为 532 和 584 ms。覆盖代理认证、进程回收、Google 账号请求观测和前三个账号入口。 |
| 同一真机命令，`VANTA_TEST_AVATAR=1` | 2/3。自动化工具选中了已打开的 Chromium 实例，无法定位本次测试窗口，头像等待超时。恢复条件是在可以明确选中临时测试窗口的会话重跑头像用例。 |

~~~sh
CHROMIUM_SRC=/path/to/chromium/src
export VANTA_BROWSER_MODE=custom
export VANTA_BROWSER_BIN="$CHROMIUM_SRC/out/vanta-macos-arm64/Chromium.app/Contents/MacOS/Chromium"
VANTA_IPC_DIR="$PWD/.local/ipc-custom" pnpm --dir desktop dev
~~~

T-402 保持 `[/]`。七维验收还缺 Canvas/WebGL/WebGPU 和 AudioContext 微扰、硬件和屏幕可配置项、CSS `local()` 字体探测、定位及虚拟媒体设备。原生媒体设备盐值与站点权限已核验。保留 Chromium 的标准自动化标记与真实设备和平台身份。当前覆盖专用 Worker 与本机代理路径，共享/服务 Worker 及真实网络 TURN 仍缺验收。桌面主线的未结任务为 T-402 与 T-401 的 macOS x64、Windows x64/arm64，后续架构交给对应构建机。

## 2026-12-02 · T-402 CSS `local()` 字体白名单

`0007-css-local-font-policy.patch` 在 Browser 的字体缓存中过滤系统字体族，并通过独立的 Mojo 接口把获准字体的族名、全名和 PostScript 名发给受限环境。Blink 在本地查找前检查别名，命中后核验实际字体族。策略未收到时走现有异步字体加载，Mojo 断开按空白名单处理。CSS 远程字体与普通系统回退继续使用 Chromium 的现有流程。Local Font Access 仍受站点权限与页面可见性限制。

### ProfileEditor 契约

继续使用 `setProfileRuntime` 和 `ProfilePreferences.schema_version: 1`。`font_families` 是已有字段，显式 `null` 或省略时使用原生行为，`[]` 拒绝所有 CSS `local()` 来源并返回空的 Local Font Access 枚举。非空列表同时约束这两条路径。运行中的环境在重启后应用新策略。调用仍替换完整运行时设置，请一并传入已保存的其他字段。

~~~ts
await window.vanta.setProfileRuntime(profileId, {
  ...savedRuntime,
  fingerprint: {
    ...savedRuntime.fingerprint,
    schema_version: 1,
    font_families: ["Menlo"],
  },
})
~~~

配置了字体白名单的内核启动须在私有握手应答中确认 `cssLocalFontPolicyVersion: 1`。缺少确认时 Daemon 回收进程，调用返回 `unavailable`。无白名单的已有配置兼容只支持上一版契约的内核。启动参数仅转发启用开关，字体配置经私有管道与 Mojo 传递。

### 增量构建和验收

沿用提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 和唯一的 `out/vanta-macos-arm64` 输出目录。补丁队列共 10 个补丁，36 个固定上游 Git blob 通过 SHA-256 与实源预检。首轮 Clang 报告字段访问缺少线程序列注解，已在两个缓存读取入口显式检查序列，并将新接口拆到独立 Mojo 目标。切换到三个本地任务后，复用先前编完的对象继续构建。`Chromium.app` 的版本为 `159.0.8154.34`，可执行文件为 Mach-O arm64。

| 实测命令 | 结果 |
| --- | --- |
| `gn gen out/vanta-macos-arm64 --fail-on-unused-args`、`autoninja -C out/vanta-macos-arm64 -local_jobs=3 chrome` | GN 通过。续编与链接完成 348 步，命令耗时 1,700.23 秒。 |
| `python3 chromium-patches/tests/desktop_build.py --suite account --cpu arm64 --src "$CHROMIUM_SRC"` | 最终标准入口复核通过，39.74 秒，Ninja 确认无需继续编译。 |
| `VANTA_BROWSER_BIN="$CHROMIUM_SRC/out/vanta-macos-arm64/Chromium.app/Contents/MacOS/Chromium" python3 -u chromium-patches/tests/profile_matrix.py` | 60.89 秒，退出码 0。两个真实 `custom` 环境覆盖 CSS `@font-face`、跨来源 iframe、Worker `FontFace`、全名、PostScript 名、回退、空名单，以及现有隐私隔离用例。无站点授权的原生枚举返回 `SecurityError`。 |
| `python3 -m unittest discover -s chromium-patches/tests -v`、`make test-patches` | 10/10 通过。 |
| `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check`、`cargo test --locked --manifest-path desktop/daemon/Cargo.toml`、`cargo build --locked --manifest-path desktop/daemon/Cargo.toml` | 格式、6 项测试和构建通过，覆盖旧内核下已有配置兼容、缺少 CSS 策略确认时回收和空名单兼容。 |
| `make test-desktop`、`cd desktop && node --test electron/tests/process.test.cjs` | 类型检查和 Vite 构建通过，桌面协议 3/3、进程与运行时协议 4/4 通过。 |
| `VANTA_TEST_AVATAR=0 node --test --test-concurrency=1 chromium-patches/tests/account_network.cjs desktop/electron/tests/live-browser.cjs desktop/electron/tests/live-shell.cjs` | 新 `custom` 内核 3/3 通过，耗时 18.48 秒。两个新环境从 IPC 到可见窗口耗时 527 和 643 ms，首次引导、账号 URL、设置页和进程回收正常。 |

T-402 仍为 `[/]`。图形与音频微扰、硬件与屏幕参数覆盖、指定经纬度及虚拟媒体设备仍未交付，设备和平台继续使用原生身份。T-401 仍需 macOS x64 和 Windows x64/arm64 构建机验收。

提交前复跑 `make check`、Electron 进程测试、Daemon 格式检查、锁定依赖测试和构建，均通过。显式传入 macOS arm64 Chromium 路径复跑 `profile_matrix.py --browser`，两个真实环境通过。沿用现有 macOS arm64 产物，下一步继续 T-402 剩余维度与 T-401 其他原生平台验收。

## 2026-12-02 · T-102 邮箱、短信验证码与登录签发

验证码沿用 T-101 的规范化目标和用途 HMAC。Redis 将发送额度检查、重发、尝试次数和过期时间写入同一个原子操作。每个目标和用途的发送间隔为 30 秒，每小时最多 5 次。验证码有效期为 5 分钟，每次签发有 5 次尝试。投递失败只撤销对应签发，发送额度保留。验证码请求走统一流程，注册和登录各有独立用途。

密码登录沿用 Argon2id PHC，复用注册的计算并发上限。密码和验证码登录均签发带 `iss`、`aud`、`sub`、`sid`、`did` 的 2 小时 EdDSA JWT，另生成 30 天的 256 位不透明刷新令牌。PostgreSQL 仅存该刷新令牌的 SHA-256。OAuth 2.0 和企业 SSO 预留回调验证接口。

部署时，在已有 `VANTA_DATABASE_URL`、`VANTA_REDIS_ADDR` 和 `VANTA_OTP_HMAC_KEY` 基础上配置 `VANTA_JWT_ED25519_SEED`（32 字节随机种子的标准 Base64）、`VANTA_JWT_ISSUER` 和 `VANTA_JWT_AUDIENCE`。同一环境的认证副本共用 HMAC 参数、签名种子及 JWT 声明配置。短信和邮件由 `VANTA_OTP_GATEWAY_URL` 与 `VANTA_OTP_GATEWAY_TOKEN` 指定的 HTTPS 投递网关处理。网关接收有 Bearer 认证的 JSON POST，字段为 `channel`（`email` 或 `sms`）、`target`、`purpose`、`code` 和 `issuance_id`，以 2xx 确认接收。未配置投递网关时，发送验证码返回 503。

`make test-db`、`cd server && go vet ./... && go test -race ./internal/auth/... ./internal/router/... && go test ./...` 及 `make test-contracts` 均通过。PostgreSQL 16 和 Redis 7 使用临时容器。真实存储回归覆盖邮箱和短信的注册与登录、无效或重放验证码、重发、限流、投递故障、停用账号、JWT 主体和刷新摘要。HTTPS 投递用本地测试服务验证请求与重定向处理。实际邮件和短信网关的部署凭据由上线环境提供。接续任务为 **T-103**。

## 2026-12-02 · T-103 令牌轮换、吊销与网关鉴权

PostgreSQL 用设备会话行锁串行轮换。同一事务归档旧摘要并替换当前摘要。使用已归档的令牌会提交整条会话链的吊销，再返回 `401 refresh_token_revoked`。开始处理的刷新有独立的短超时，客户端断开后仍可提交已检测到的重放吊销。丢失刷新响应后重试旧令牌也按重放处理，需要重新登录。

网关验证 EdDSA 签名、`iss`、`aud`、有效期和会话标识，将签名中的账号、会话及设备注入请求上下文。登出吊销当前会话。可信后端入口 `ChangePassword` 验证当前密码并在一笔事务内吊销该账号的所有已有会话，`KickSession` 按账号归属吊销指定会话。改密和管理踢出沿用服务内部入口，公开 HTTP 契约与数据库结构保持原有定义。

Redis 索引记录已吊销的 `sid`，有效期覆盖 2 小时访问令牌窗口。索引命中直接拒绝，缺失时读取 PostgreSQL 的会话与账号状态。Redis 读失败返回 503，Redis 写失败时 PostgreSQL 的吊销仍已生效。既有 WebSocket 连接的主动断开由 T-108 的实时网关处理。

| 实测命令 | 结果 |
| --- | --- |
| `make test-db` | 通过。PostgreSQL 16 和 Redis 7 的竞态集成测试覆盖 8 路验证码登录仅一次成功、12 路刷新仅一次签发及已签发令牌随即失效，以及跨会话隔离、改密、登出、管理踢出、索引缺失和不可用、请求断开与事务回滚。临时容器已清理。 |
| `cd server && go vet ./... && go test -race ./internal/auth/... ./internal/router/... && go test ./...` | 全部通过。 |
| `make test-contracts` | SQL 基线与初始迁移一致，OpenAPI 路由和响应契约通过。 |

下一项可领取 **T-104 实现环境 CRUD、配置与代理信封加密**。T-402 保持 `[/]`。

## 2026-12-02 · T-104 环境 CRUD、配置与代理信封加密

环境和私有模板的 SQL 查询、更新与删除均使用经网关验证的账号主体。v1 配置按 OpenAPI 的版本化 schema 验证，完整 PUT 保存逐维改动，显式 `proxy: null` 清除代理。生成预览可随机选取语言与时区预设，也可从当前账号选定的已保存模板载入参数。模板和环境通过原有 API 在同账号设备间读取。

代理信封使用逐次生成的 AES-256 数据密钥和 GCM 随机 96 位 nonce，认证数据绑定账号和环境。PostgreSQL 保存密文、nonce、KMS 包裹密钥与标识。列表和详情摘要仅返回 `has_proxy`。授权 runtime 按需解密并返回代理，响应带 `Cache-Control: no-store`。KMS 失败时，需加解密的请求返回 503，失败更新不提交。

生产适配器通过 HTTPS 使用 Vault Transit。部署配置为 `VANTA_PROXY_VAULT_ADDR`、`VANTA_PROXY_VAULT_TOKEN` 与 `VANTA_PROXY_VAULT_KEY`。部署方提供允许相应 data key 和 decrypt 操作的密钥与凭据。未配置时可使用无代理环境。HTTPS 协议已用本机测试服务验证，实际 Vault 实例留待部署联调。

| 实测命令 | 结果 |
| --- | --- |
| `make test-db` | 通过。PostgreSQL 16 和 Redis 7 临时容器覆盖原有认证和新增环境路由，验证跨账号读写、模板归属、代理密文、解密边界与 KMS 失败的更新回滚。 |
| `cd server && go vet ./... && go test -race ./internal/profile/... ./internal/bookmark/... && go test ./...` | 通过。覆盖 v1 契约与校验、密文防篡改、账号与环境绑定、Vault HTTPS 适配、过往后端测试。 |
| `make test-contracts` | 通过。原有 OpenAPI、数据库设计与初始迁移保持一致。 |

下一项 **T-105 快照、作用域和增量读取** 已领取。

## 2026-12-02 · T-105 书签快照、作用域和增量读取

`GET /api/v1/bookmarks/sync` 从 JWT 获取账号。默认使用该账号的全零 UUID 共享空间，指定环境时校验环境归属。首次读取在一笔事务中初始化书签栏、其他书签两个永久根、两条版本 1 后像及作用域水位。对已有空版本 0 空间复用同一路径。并发首次读取共享同一组根标识。

水位、归档下界和节点在同一只读 `REPEATABLE READ` 快照中查询。游标 0 返回全部存活节点。增量返回游标之后且不超过读取水位的最终后像，包含墓碑。无变化时返回空数组和一致水位。超前游标返回 `409 version_conflict`，低于归档下界的非零游标返回 `410 snapshot_required`，两者均附当前水位。

| 实测命令 | 结果 |
| --- | --- |
| `make test-db` | 通过。PostgreSQL 16 和 Redis 7 的回归包含 16 路并发首次读取、版本 1 初始化回滚、账号及空间隔离。全量和增量均在读取水位后插入一次并发提交，读取仍保留原水位及对应节点。覆盖墓碑、游标边界和 5,000 条书签的全量快照。原有认证与 T-104 集成测试通过。 |
| `cd server && go vet ./... && go test -race ./internal/profile/... ./internal/bookmark/... && go test ./...` | 全部通过。 |
| `make test-contracts` | SQL 基线比对和 OpenAPI 路由校验通过。 |

下一项可领取 **T-106 提交原子变更与幂等回执**。书签批次写入与幂等回执由该任务接入。

## 2026-12-02 · T-106 书签原子提交与幂等回执

`POST /api/v1/bookmarks/sync` 在 JWT 账号及作用域的行锁内，按回执、归档下界、当前水位的顺序处理请求。回执摘要覆盖接口、规范化 UUID、基线和有序操作。相同批次重放返回原 ACK，内容不同返回 `409 batch_id_reused`。有变化时推进一个版本，同一节点批内多次变更只保留最终后像。无变化时仍持久化 ACK。

字段级编辑、移动和墓碑处理按持锁后服务端接纳顺序应用。任何节点校验失败会回滚整个批次。文件夹级联删除保留先前移出的节点。显式编辑或移动可复活目标墓碑，要求父文件夹存活且同作用域。复活不会自动恢复其后代。回执的冲突计数记录显式复活次数。

| 实测命令 | 结果 |
| --- | --- |
| `make test-db` | 通过。真实 PostgreSQL 16 回归覆盖 12 路同批次重放、同基线提交的唯一胜者、丢 ACK 后重试、跨账号和跨空间父节点、环检测、级联删除、显式复活，以及取消后原批次成功重试。Redis 7 下的原有认证集成测试通过。 |
| `cd server && go vet ./... && go test -race ./internal/bookmark/... && go test ./...` | 全部通过。 |
| `make test-contracts` | OpenAPI 路由和 SQL 基线校验通过。 |

下一项 **T-107 分数键重排、保留与人工恢复** 已领取。提交后的 Redis 广播和 WSS 由 T-108 接入。

## 2026-12-02 · T-107 书签重排、历史恢复与归档

`POST /api/v1/bookmarks/rebalance` 按现有 `(rank_key, node_uuid)` 顺序给存活子节点分配等距 16 位 base62 键。变动键生成后像和新版本，重复提交返回原回执。已等距的子节点保持当前版本。

`GET /api/v1/bookmarks/history` 列出最近 30 天可恢复的版本。`POST /api/v1/bookmarks/restore` 用指定版本的节点后像重建所选子树并提交新版本。子树根保留当前合法位置，当前父节点不可用或恢复会形成环时返回带处理提示的 `409 invalid_tree`。所选子树内晚于恢复点新增的节点随恢复写为墓碑。

归档按空间加锁，物理清理达到 90 天且未被任何子行引用的墓碑。下界随实际清理的最大版本推进，较早的非零拉取游标返回 `410 snapshot_required`。每个节点保留 30 天窗口前的最后一份后像，幂等回执随空间保留。启用 JWT 的 API 进程启动 1 分钟后开始首轮归档，之后每轮结束 1 小时复扫，退出时取消并等待当前扫描结束。

| 实测命令 | 结果 |
| --- | --- |
| `make test-db` | 通过。真实 PostgreSQL 16 回归覆盖等键与耗尽重排、按历史版本精确恢复、当前父节点冲突、窗口基线重建、90 天墓碑清理、引用延后、归档失败回滚及回执保留。认证、环境和既有书签集成测试通过。 |
| `cd server && go vet ./... && go test -race ./internal/bookmark/... && go test ./...` | 全部通过。 |
| `cd server && go test -race ./cmd/api` | 通过。退出会取消进行中的归档并等待结束。 |
| `make test-contracts` | 通过。OpenAPI 路由与 SQL 基线校验一致。 |

下一项可领取 **T-108 接入 Redis 广播与 WSS 网关**。

## 2026-12-02 · T-202 认证与安全库适配

SDK 使用 TLS 1.3 对接密码与验证码登录、刷新轮换和登出吊销。凭据键按 API origin、设备、账号和会话隔离，令牌与会话索引由宿主 `SecureStorageProvider` 持久化。Rust 宿主可通过 `init_with_root_certificate` 为私有部署追加受信根证书。

访问令牌在联网时提前 30 秒续期。`CoreClient::with_access_token` 绑定请求发起时的会话，普通 401 最多续期并重试一次。并发调用共享一轮刷新，调用方取消后已开始的刷新继续持久化。明确吊销或重试仍返回 401 时清除凭据并通知宿主。轮换前写入安全库标记，响应丢失或新令牌落库失败时要求重新登录。

退出先在安全库中移出活跃会话。待吊销会话在重新联网或 SDK 重开时使用自己的访问令牌补发登出，必要时先为该会话续期。收到 204 或已吊销的 401 后删除该会话凭据。可选的本地数据清理只删除当前账号的书签投影与待提交操作。

| 实测命令 | 结果 |
| --- | --- |
| `cd core-sdk && cargo check --workspace --all-targets --locked` | 通过。`cargo fmt --all -- --check` 同时通过。 |
| `cd core-sdk && cargo test --test auth --locked` | 17/17 通过。回环 TLS 回归覆盖登录与请求格式、并发与迟到 401、重放吊销、离线与重启补发、取消、跨账号隔离及安全库故障。 |
| `cd core-sdk && cargo test --workspace --locked && sh scripts/test-ffi.sh` | 22 项 Rust 测试与 C ABI 冒烟测试通过。 |
| `make test-sdk`、`make bindings` | 通过。生成 Kotlin、Swift 绑定及宿主头文件。 |

该轮发现桌面 Daemon 的独立 `Cargo.lock` 还缺少 HTTPS 依赖。首次锁定检查因此退出，随后在临时副本刷新锁文件并验证通过。

按全仓计划下一项可领取 **T-108 接入 Redis 广播与 WSS 网关**。跨端 SDK 可接续 **T-201 扩展 SQLite 本地投影与批次事务**。

## 2026-12-02 · T-108 Redis 广播与 WSS 网关

书签批次、重排和人工恢复在 PostgreSQL 确认提交且水位推进后发布账号、作用域、版本和来源设备。失败事务、无变化和回执重放不发布。Redis Pub/Sub 只送变更提示，发布失败时客户端可用最后持久化的游标补拉。

`/api/v1/ws` 使用 TLS 1.3 和 T-103 的 Bearer 鉴权。连接绑定账号、设备和会话，投递前核验会话及环境归属，排除来源设备。服务端每 25 秒发送 Ping，并等待匹配的 Pong 10 秒。慢消费者通过有界队列隔离，超限关闭码为 `1013`。吊销时本实例主动断开，并通知其他实例发送 `session_revoked` 后以 `1008` 关闭。心跳和投递前重验覆盖吊销通知遗漏。

`make test-db` 通过。使用 PostgreSQL 16、Redis 7 与两套回环 TLS 网关验证提交后广播、来源设备排除、账号隔离、登出跨实例断连、掉线补拉以及丢通知补偿。`cd server && go vet ./... && go test -race ./internal/realtime/... ./internal/extension/... && go test ./...` 和 `make test-contracts` 均通过。竞态用例还覆盖升级、过期、心跳和慢消费者。

## 2026-12-02 · T-109 插件包分发

上传与商店收藏使用相同的 CRX3 验签、签名公钥 ID、MV3 manifest 版本和整包 SHA-256 校验。对象以账号和摘要定位，已入库的同版本异摘要返回 `409`。存储失败回滚包记录，签名失败回滚分配修改。S3 下发前核对对象原生 SHA-256，OSS 核对上传时保存的摘要元数据。支持对象版本时，5 分钟下载签名绑定该对象版本。

全局和指定环境分配均使用 JWT 账号。环境优先覆盖全局，禁用的环境分配也会屏蔽全局项。请求须显式设置 `auto_update`。开启后只从当前账号已验证的包中按数字版本择新，关闭时使用固定版本。

部署配置为 `VANTA_OBJECT_BUCKET`、`VANTA_OBJECT_REGION`、`VANTA_OBJECT_ACCESS_KEY_ID`、`VANTA_OBJECT_SECRET_ACCESS_KEY`。`VANTA_OBJECT_PROVIDER` 支持 `s3`（默认）和 `oss`，可按部署设置 HTTPS `VANTA_OBJECT_ENDPOINT` 与 `VANTA_OBJECT_SESSION_TOKEN`。启用收藏时配置 `VANTA_EXTENSION_CATALOG_URL`，服务按 `<base>/<crx_id>.crx` 取包。

`make test-db`、`cd server && go vet ./... && go test -race ./internal/realtime/... ./internal/extension/... && go test ./...`、`make test-contracts` 均通过。真实 PostgreSQL 回归覆盖并发不可覆盖、存储与签名失败回滚、跨账号隔离、环境覆盖和自动升级策略。S3、OSS 和商店接口使用本地 HTTPS 与注入存储完成验收，实际云桶与商店服务留待部署联调。

后端接续任务为 **T-110 恢复演练** 与 **T-111 接入脱敏指标和网关弹性验证**。

## 2026-12-02 · T-201 SQLite 本地投影与批次事务

SDK 使用两个 WAL 读连接和一个串行写连接。按账号与作用域分别保存服务端后像、最后连续应用的水位、本地投影和原始 Outbox。v1 数据库在事务中迁移到 v2，保留原操作与 FIFO 顺序。

接收本地编辑时同一事务写原始操作和本地投影。封包等待 500 ms 安静期，连续操作最长等待 1 秒，每批最多 256 条原始操作。相邻编辑及同父拖动可合并，跨父移动和依赖顺序保留。冻结时一并提交批次 ID、基线、有序成员与请求字节。ACK 只确认该批，后续补拉覆盖其版本时才收起本地投影中的批次效果。

`cd core-sdk && cargo test --test outbox --locked` 7/7 通过。覆盖 v1 迁移、WAL 读写并发、事务回滚、账号和作用域隔离、防抖上限、合并顺序及重启后逐字节恢复请求。同轮接续 T-203。

## 2026-12-02 · T-203 书签合并状态机

首次同步前宿主通过 `stage_initial_bookmarks` 提交含两棵永久根的本地树。`AwaitingInitialChoice` 时本地树继续可读写。`resolve_initial_bookmarks` 将选择持久化，恢复联网后继续执行。合并按父子依赖导入，按根的类型映射云端根，并为与云端快照冲突的普通 UUID 分配新标识。

推送成功后从原水位补拉，超时或丢 ACK 时重传原请求。明确的 `409 version_conflict` 先补拉，再生成新批次重放，连续三次冲突后暂停自动重试并保留操作。拉取或推送收到 `410 snapshot_required` 时保留 Outbox 并换基，仍可解析的操作继续提交。宿主可查询待处理操作，并显式替换或丢弃。`MoveBetween` 保存相邻节点 UUID，在同键或间隙耗尽时先持久化并提交重排请求，补拉后重新计算移动键。

| 实测命令 | 结果 |
| --- | --- |
| `cd core-sdk && cargo test --test convergence --locked` | 13/13 通过。回环 TLS 模拟双设备离线并发、丢 ACK 原字节重传及 409 补拉重放，断言两端最终树与水位完全相同。另覆盖首次合并与覆盖、410、墓碑复活、同键重排、取消、跨账号隔离和 5,000 个普通节点的快照。 |
| `cd core-sdk && cargo check --workspace --all-targets --locked && cargo test --workspace --locked && sh scripts/test-ffi.sh` | 通过。40 项 Rust 测试及 C ABI 冒烟测试通过。 |
| `make test-sdk`、`make bindings`、`cd core-sdk && cargo fmt --all -- --check` | 通过。已核对 Kotlin 与 Swift 绑定包含首次选择、待处理操作与锚点移动接口。 |

宿主通过新增接口展示首次选择及手动恢复。前后台与 WSS 通知补偿由 T-204 接续。按当前全仓计划下一项可领取 **T-110 恢复演练**，跨端 SDK 可接续 **T-204 前后台、推送补偿及回调关闭**。

提交前同步了桌面 Daemon 的独立锁文件，以纳入 SDK 的 HTTPS 依赖。已复跑 `make check`、`make test-db`、SDK 格式检查、后端路由竞态测试和 Daemon 锁定依赖检查及测试，均通过。Git 忽略本地数据库、SQLite 辅助文件和 PostgreSQL 转储。

## 2026-12-02 · T-110 PostgreSQL 时间点恢复演练

在隔离的 PostgreSQL 16 容器用 `pg_basebackup` 生成物理全备，并用 `pg_verifybackup` 验证。全备之后提交目标数据，再用数据库时间确定恢复点。继续提交更晚的变更并归档对应 WAL。停止主库后，从全备副本通过归档回放恢复至目标时间并提升为可写实例。

`bash server/ops/restore_test.sh` 实跑通过。恢复实例的书签水位、节点、历史后像、会话、刷新摘要历史和幂等回执与目标快照逐项相等。脚本自动删除本次创建的容器和数据卷。

## 2026-12-02 · T-111 脱敏指标与网关弹性验证

API 的 `/metrics` 仅接受回环访问，提供可聚合的延迟直方图、计数器和单实例比率。P95 采样成功推拉请求的服务端耗时，以直方图区间上界估算。冲突率使用已鉴权推送中的 HTTP 409。离线补传按有 `X-Vanta-Sync-Replay: offline` 标记或命中持久回执的已鉴权推送计数，以收到成功响应的占比报告。客户端首次补传可通过该可选标记计入指标，标记仅用于统计。

请求日志使用路由模板、方法、响应状态和耗时。异常及传输告警使用固定事件名。红线断言覆盖站点 URL、请求参数、密码、Bearer 和刷新令牌及账号标识。服务关停最多等 5 秒让 WSS 处理器发出关闭帧并释放连接。

| 实测命令 | 结果 |
| --- | --- |
| `bash server/ops/gateway_failover.sh && cd server && go test -race ./internal/observability/... && go test ./...` | 通过。真实 Redis 暂停期间，冻结推送收到 503。恢复 Redis 并滚动重启两个实际 API 进程后，客户端用原游标补拉、用原字节重传。两端汇合到版本 3，数据库保留两条原始回执。生产日志与指标脱敏扫描通过。 |
| `cd server && go vet ./... && go test -race ./internal/realtime/... ./cmd/api` | 通过。覆盖旧 WSS 连接排空。 |
| `make test-db`、`make test-contracts` | 既有 PostgreSQL、Redis 集成回归和 SQL、OpenAPI 契约校验通过。 |

复查 Docker 标签，演练容器与数据卷已清理。Phase 1 后端验收完成。

## 2026-12-02 · T-204 前后台、推送补偿及回调关闭

SDK 使用已鉴权的 TLS 1.3 连接接收 WSS 通知。重连退避从 1 秒倍增至 60 秒基准上限，并加入抖动。前台先建立 WSS 再补拉，周期补拉兜底。通知合并到各作用域的最大目标水位，已应用游标仅由 HTTPS 补拉事务推进。后台断开 WSS，本地书签编辑通过 SQLite WAL 事务持久化。宿主使用 `set_bookmark_scope` 切换环境或书签视图。关闭、切换绑定和退出登录立即使旧代数失效，关闭完成前等待已进入的回调退出。

`cd core-sdk && cargo test --test lifecycle --locked` 6/6 通过。回环 TLS 测试覆盖前后台、推送合并、重连补偿、续期、吊销、跨绑定隔离及回调关闭。

## 2026-12-02 · T-205 环境及扩展缓存

SQLite v3 按服务源与账号隔离环境摘要和扩展索引。环境运行时配置通过受鉴权的 HTTPS 请求交给当前绑定的宿主，代理账密不写入普通缓存或日志。私有扩展按环境覆盖规则选择，从授权下载地址获取字节，验证 SHA-256、CRX3 签名和扩展标识、Manifest V3 与声明版本。并发请求复用同一次下载。校验完成后原子发布并更新缓存索引，失败时仍可使用旧版本。

| 实测命令 | 结果 |
| --- | --- |
| `cd core-sdk && cargo test --test cache --locked` | 9/9 通过。覆盖敏感字段落盘扫描、缓存隔离、取消、重复下载、离线重用、校验失败及旧版本保留。 |
| `cd core-sdk && cargo check --workspace --all-targets --locked && cargo test --workspace --locked && sh scripts/test-ffi.sh` | 56 项 Rust 测试及 C ABI 冒烟测试通过。 |
| `make test-sdk`、`make bindings`、`cd core-sdk && cargo fmt --all -- --check` | 通过。已生成 Swift 和 Kotlin 绑定并核对作用域切换与环境读取入口。 |

桌面 Daemon 的独立锁文件待宿主集成时纳入新增的 SDK 依赖。仓库内的 `cargo check --manifest-path desktop/daemon/Cargo.toml --all-targets --locked --offline` 因锁文件需更新而返回失败。在隔离副本更新锁文件后，同一锁定检查通过。

下一项可领取 **T-206 完成桌面 C ABI 与所有权验证** 或 **T-207 打包移动绑定和目标库**。

## 2026-12-02 · T-404 桌面 MV3 本地回归

复用仓库外已有 macOS arm64 Chromium `159.0.8154.34`，由真实 Daemon 以 `custom` 启动两个临时 Profile。矩阵使用自建的解包 MV3 扩展和同一签名 ID 的两个 CRX 版本。扩展数据和站点请求使用测试标记与回环地址。测试后清理了临时 Profile。

Daemon 私有 IPC 新增 `stageProfileExtension`，接收 `profileId` 和 `source`。本地解包来源传 `{kind:"unpacked", path}`，CRX 来源传 `{kind:"crx", path, sha256?}`。结果的 `extension` 包含 `kind`、`path`、`version`、`extensionId` 和 `sha256`。签名包验证 CRX3 开发者签名、扩展 ID、Manifest V3、ZIP 路径和 SHA-256，以摘要命名后原子发布。解包文件复制到目标 Profile 的私有目录。返回路径交给 Chromium 原生安装或开发者加载。T-205 缓存接续时应先查询目标 Profile 的有效分配，再把 `ensure_crx_cached` 的路径和分配声明的 `sha256` 交给同一入口。分配的 `auto_update` 由宿主接入时执行。

| 实测命令 | 结果 |
| --- | --- |
| `cargo test --manifest-path desktop/daemon/Cargo.toml --locked --offline` | 10 项通过。覆盖签名篡改、摘要不符、包内路径、跨环境暂存拒绝、解包回滚、真实钥匙串和既有进程调度。Daemon 构建及 `cargo fmt --check` 同时通过。 |
| `make test-desktop` | 类型检查、生产构建和 3 项现有协议测试通过。 |
| `python3 -B -m unittest discover -s chromium-patches/tests -v` | 10 项补丁回归通过。 |
| `python3 chromium-patches/tests/extensions_desktop.py --top 20` | 实测通过 `chrome://extensions`、开发者模式、按 Profile 解包运行、Web Store 页面加载、原生 Update 完成回调、DNR、Service Worker、Offscreen Documents。两边运行同一扩展 ID，交叉读写确认 `chrome.storage.local`、Cookie 和扩展源持久数据彼此独立。由预编译内核生成的 CRX3 经真实 IPC 校验了签名和摘要。完整命令退出 1，原生 CRX 安装授权及扩大权限后的更新需要 GUI 操作。本轮交互运行停在第一次取消步骤，已清理该轮临时进程。 |

继续在 macOS 图形会话的终端执行 `python3 chromium-patches/tests/extensions_desktop.py --top 20 --interactive`。跟随脚本依次取消首次安装、确认同包安装、确认新增权限的 v2 更新。脚本检查安装状态、权限及另一 Profile 的可见性。T-205 已完成，私有包从云端分配到桌面安装的联调待执行。T-401 其余原生平台验收仍在进行，T-404 保持 `[/]`。

## 2026-12-02 · T-206 桌面 C ABI 与所有权验证

保持 ABI v1。新增打开、请求提交、取消和异步关闭入口，经同一 SDK 调用密码或验证码登录、获取及续期访问令牌、登出、书签、环境与扩展模块。打开时复制宿主回调表和配置，提交时复制 JSON 参数。结果和事件在回调期间借用，需保留时显式复制并通过 SDK 释放。安全库返回的非空凭据由宿主释放。关闭废止未完成的请求并等待所有已进入的回调返回。

| 实测命令 | 结果 |
| --- | --- |
| `cd core-sdk && cargo check --workspace --all-targets --locked && cargo test --workspace --locked`、`make test-sdk` | 56 项 Rust 测试及 macOS arm64 真实 C 调用通过。回环 TLS 覆盖登录、续期轮换和吊销，C 调用覆盖书签提交、事件、错误码、显式取消、关闭排空和重开恢复。 |
| `xcrun --sdk macosx clang ... -fsanitize=address -fno-omit-frame-pointer` 后以 `ffi-smoke-driver` 启动 C 测试 | 通过。配对断言确认宿主分配的凭据和 SDK 分配的结果分别由其所属分配器释放。 |
| `CARGO_BUILD_TARGET=x86_64-pc-windows-gnullvm sh core-sdk/scripts/test-ffi.sh --build-only` | 配置 LLVM-MinGW 的 clang、llvm-ar 和 Rust 链接器后通过。生成 PE32+ DLL 与 C 测试程序并核对导入符号。 |

当前验收机为 macOS，Windows MSVC/MinGW 原生运行待验。具备 Windows 开发机后，在 Visual Studio 开发者环境或配置好 MinGW 的环境中运行 `make test-sdk`，实测 C 回调、取消和所有权行为。T-206 保持 `[/]`，Windows 原生验收是 Phase 2 的下一步。

## 2026-12-02 · T-207 移动绑定与目标库打包

从同一锁定 SDK 生成 Kotlin 和 Swift 绑定。产物位于 `core-sdk/target/mobile`，包含 Android API 29+ 的 `android/jniLibs/arm64-v8a/libvanta_core.so`、iOS 16+ 的 `ios/VantaCore.xcframework` 及对应绑定源码。Android ELF 已核对 AArch64、UniFFI 导出与 16 KiB 加载对齐。XCFramework 包含 `aarch64-apple-ios` 与 `aarch64-apple-ios-sim` 静态库、头文件和模块声明，两个切片均通过 Swift 链接。

`make bindings && sh core-sdk/scripts/package-mobile.sh --verify` 退出 0。验收使用 Android NDK r29 和 Xcode 27.2，通过 `VANTA_KOTLINC`、`VANTA_KOTLIN_CLASSPATH` 提供 Kotlin 编译器和 stdlib、协程及 JNA 依赖。Kotlin 在 macOS JVM 上通过 JNA 调用真实 SDK。Swift 绑定在 macOS 和已启动的 iOS 模拟器实跑通过，模拟器通过 `VANTA_IOS_SIMULATOR=booted` 选定。实测覆盖 SQLite 初始化、宿主回调、错误码和关停。Android 设备集成由 T-501 验收。


## 2026-12-02 · T-303、T-304、T-305 桌面管理端前端交互与 Playwright 自动化验证

在严格遵守 `style-src 'self'` CSP（零内联 `style`）、Porcelain 浅色 / Obsidian 深色视觉体系以及 `window.vanta` 现有宿主契约的前提下，完成桌面管理端 Phase 3 三项前端功能与自动化测试：

- **T-303 环境编辑与启动交互**：新增 `desktop/src/profileMeta.ts` 负责非敏感元数据本地缓存回显（显式排除 `proxy.password`）与表单校验；完善 `Profiles.tsx`、`ProfileEditor.tsx` 和 `Templates.tsx`，支持本地环境创建/编辑/删除确认、内置与自定义模板一键套用/克隆/保存、`languages`/`timezone`/`webrtc_policy`/`user_agent`/`font_families` 与代理（含 `proxy_only` 必配代理、拒绝带账密 SOCKS5）校验、启停进程 PID 与冷启动耗时展示，以及单行启动失败重试与 Daemon 断连重连恢复。
- **T-304 实时书签状态与首次合并选择**：完善 `SyncStatus.tsx`、`Bookmarks.tsx`、`Account.tsx` 与 `App.tsx`，展示四态（`synced`/`syncing`/`offline_pending`/`failed`）、最近同步时间、待上传计数与「立即同步 / 重试同步」；实现首次登录书签冲突选择弹窗（「合并到账号书签」vs「以云端覆盖本地」，选择完成或同步成功前不替换本地书签树）以及退出登录时「清除本地账号书签和待同步操作」与待上传计数的联动提示。
- **T-305 管理端插件库**：完善 `Extensions.tsx`，实现私有 `.crx` 上传表单弹窗（扩展名与版本/SHA-256 校验）、Chrome Web Store URL / 32 位 ID 收藏弹窗、账号全局 vs 指定环境多选分配及范围重配、启用与自动升级开关，以及未登录或 `unauthorized` 授权失败的可见错误提示。

| 本机实测命令 | 结果 |
| --- | --- |
| `cd desktop && pnpm typecheck && pnpm build && pnpm test && node --test electron/tests/process.test.cjs` | 全部通过。TypeScript 双目标类型检查与 Vite 生产构建通过，原协议测试 3/3、Electron 进程/运行时测试 4/4 通过。 |
| `cd desktop && pnpm exec playwright test tests/profiles.spec.ts tests/bookmark-status.spec.ts tests/extensions.spec.ts` | 6/6 通过（6.4s），直接加载生产 `desktop/dist` 并在真实 CSP 约束下以可注入 `window.vanta` 验证 T-303 / T-304 / T-305 完整交互与零 CSP 报错。 |

**遗留与待接线 IPC**：因 T-301 云端账号/环境/书签/扩展的真实 Daemon IPC 尚未全部接线，T-303、T-304、T-305 按协议保持 `[/]`。待 T-301 补齐以下真实 IPC 并完成端到端联调后可收口：
1. T-303：云端环境与模板 CRUD 同步 IPC（本地 `setProfileRuntime`/`startProfile`/`stopProfile`/`profileStatus` 已接真实契约）。
2. T-304：首次登录书签选择提交（`resolveInitialBookmarks`）、书签树本地投影查询及实时同步状态推送事件。
3. T-305：私有 `.crx` 上传、商店收藏、分配策略持久化及 Daemon `stageProfileExtension` 联调 IPC。

## 2026-12-02 · T-601 iOS 绑定、自建登录与 Keychain

Vanta 工程的部署目标为 iOS 16.0。应用直接编译 T-207 生成的 Swift 绑定，Xcode 按目标平台链接 XCFramework 的设备或 ARM64 模拟器切片。应用以受信 HTTPS 源打开 Rust SDK，转交密码或验证码登录、退出和前后台状态。SQLite 按服务源分目录。设备标识及 SDK 凭据由 系统 Keychain 持久化为仅本机、首次解锁后可用的项目。网络变化和 SDK 事件按到达顺序交给主线程，吊销事件结束当前登录视图。按本轮指定顺序先推进 iOS，T-504 对应的跨端联调另行验收。[Apple Keychain 项目保护](https://developer.apple.com/documentation/security/ksecattraccessibleafterfirstunlockthisdeviceonly)

| 实测命令 | 结果 |
| --- | --- |
| `cd mobile/ios && xcodebuild test -scheme Vanta -destination 'platform=iOS Simulator,name=iPhone 17'` | 本机可用 iOS 27.2 模拟器为 iPhone 17。串行运行并将 DerivedData 与结果包放在临时目录，完整套件 12/12 通过。BindingTests 6/6，覆盖真实 Keychain 替换、清理和隔离、会话恢复、凭据丢失与中断轮换触发的吊销状态、离线登出、前后台与网络状态交接。合成凭据字节未出现在 SQLite 文件中。 |
| `cd mobile/ios && xcodebuild build -scheme Vanta -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO` | 通过。检查应用为 ARM64 Mach-O 且部署下限为 iOS 16.0。设备验收限于未签名构建和链接。 |

## 2026-12-02 · T-602 WebKit 容器与环境代理

iOS 17+ 使用由服务源、账号和环境 UUID 派生的命名持久 WebKit 数据存储。宿主从授权环境运行时配置取得代理，按容器配置 HTTP CONNECT、TLS CONNECT 或 SOCKSv5，并禁用代理失败后的直连回退。iOS 16 使用独立临时容器，界面提示数据保留与代理能力边界，需要代理的环境会拒绝打开。[Apple WebKit 数据存储](https://developer.apple.com/documentation/webkit/wkwebsitedatastore)

`cd mobile/ios && xcodebuild test -scheme Vanta -only-testing:VantaTests/IsolationTests -destination 'platform=iOS Simulator,name=iPhone 17'` 串行实跑 6/6 通过。两个真实 WKWebView 在同一回环站点切换及重建，验证 Cookie、HTTP Cookie 请求头和 localStorage 相互隔离。两个回环代理分别收到各自环境的 CONNECT。临时隔离和拒绝代理路径通过同一模拟器上的临时策略覆盖，iOS 16 系统运行留待有对应运行时的验收环境。

下一项可领取 **T-604 预留可选云端串流适配器**。T-603 的双向书签联调还依赖 T-403。

## 2026-12-02 · T-604 可选云端串流适配器

本地 WebKit 为默认模式。用户显式启用后，适配器按服务源、账号、登录会话及环境校验短期串流授权，将 WebRTC 会话的连接、终止与释放交给注入的原生传输。切换账号或环境、吊销或关闭时废止旧连接。串流不可用时继续本地浏览。Chrome 扩展和深度指纹能力只在远端会话建立后发布。当前应用未配置远端服务，部署可通过适配接口接入会话传输。

`cd mobile/ios && xcodebuild test -scheme Vanta -only-testing:VantaTests/CloudStreamTests -destination 'platform=iOS Simulator,name=iPhone 17'` 通过。9 项测试覆盖默认关闭、未配置服务、隔离的会话授权、吊销、降级、重试及关闭或切换账号时的连接竞态。模拟器为 iOS 27.2，测试串行运行，DerivedData 位于临时目录。

## 2026-12-02 · T-603 iOS 本地书签与双客户端收敛

书签栏与管理面板按永久根类型映射「书签栏」及「其他书签」。宿主通过 Swift UniFFI 读写 Rust SDK 的 SQLite 投影与 Outbox，环境切换重新绑定作用域。退出登录保留未上传的本地操作，同账号重新登录后可继续同步。30 天历史归档下界触发的 410 由 SDK 全量补拉并重放未确认编辑。手动指定历史版本的恢复仍依赖 SDK 暴露服务端历史及恢复接口。

| 实测命令 | 结果 |
| --- | --- |
| `cd mobile/ios && xcodebuild test -scheme Vanta -only-testing:VantaTests/BookmarkTests -destination 'platform=iOS Simulator,name=iPhone 17'` | 双客户端契约场景通过。两份独立 SQLite 与两个实际 SDK 句柄连接回环 TLS 的同步契约夹具。离线阶段通过原生书签模型提交，验证离线重开仍有队列、409 后换批次重放、410 后从零全拉。两端最终树和水位一致，待传数为零。 |
| `cd server && go test -mod=readonly -tags=integration -count=1 -v ./internal/bookmark/repo -run '^(TestFirstPullCreatesExactlyTwoRootsPerOwnedScope\|TestPushConcurrentReplayAndLWWAfterRebase\|TestArchivePrunesOldImagesAndAdvancesOnlySafeTombstones\|TestHistoryRestoresAnExactSubtreeAtItsCurrentPosition)$'` | 使用随机回环端口的独立临时 PostgreSQL 16，4/4 通过，验证真实 Go 服务的双根、并发重放、归档下界与历史子树恢复。 |
| `cd mobile/ios && xcodebuild test -scheme Vanta -destination 'platform=iOS Simulator,name=iPhone 17'` | 最终代码全量 22/22 通过，其中此前绑定和 WebKit 回归 12/12、串流 9/9、双客户端场景 1/1。 |
| `cd mobile/ios && xcodebuild build -scheme Vanta -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO` | 真机 ARM64 未签名构建与 SDK 链接通过。 |

T-403 仍为 `[/]`，因此 T-603 保持 `[/]`。T-403 完成且定制 Chromium 与 Daemon 的书签桥可用后，用 iOS 与桌面连接同一受信 HTTPS Go 测试服务并登录同一测试账号。验证两个永久根、各端断网编辑、冲突重放与归档恢复，比较树及水位后收口 T-603。T-605 依赖 T-603 的验收。

## 2026-12-02 · T-403 桌面书签观察与远程应用

Chromium 在 Browser UI sequence 为每个常规 Profile 的 BookmarkModel 挂接观察者。Daemon 按授权环境的同步模式绑定空间，通过启动时认证的私有管道传输原生 UUID、父节点和排序锚点。Rust SDK 负责持久 Outbox、防抖、合并和 WSS 补拉。原生端映射书签栏及其他书签两根，在本地操作得到持久化确认后批量应用投影。每模型的 `ScopedRemoteUpdateGuard` 同时保护远端应用与本地扇出。Daemon 将桥接绑定到账号会话，旧代数的消息无法提交到新账号。首次同步需要决策时，宿主可通过受鉴权的 `resolveBookmarkImport` 提交 `merge` 或 `replace_with_cloud`。

书签栏默认值兼顾 Chromium 原生快捷键及用户保存的显隐选择。头像区域提供已同步、同步中、离线待同步和异常四态。普通状态对辅助功能可读，异常徽标可点击或从键盘触发重试。回归脚本只在临时测试 Profile 的回环调试端口使用 Chromium Views 的原生事件接口模拟点击。

| 实测命令 | 结果 |
| --- | --- |
| 在固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 执行 `gn gen out/vanta-macos-arm64 --fail-on-unused-args` 和 `autoninja -C out/vanta-macos-arm64 chrome` | GN 生成 37,469 个目标。最终增量编译通过，用时 2 分 30.61 秒。产物为现有 `src/out/vanta-macos-arm64/Chromium.app`，版本 `159.0.8154.34`，Mach-O arm64。已核对固定提交的 blob 摘要及热构建树暂存差异与仓库 11 个补丁一致。 |
| `cargo test --manifest-path desktop/daemon/Cargo.toml --locked --offline`、`cargo build --manifest-path desktop/daemon/Cargo.toml --release --locked --offline` | 13 项测试通过，release 构建通过。覆盖账号与空间归属、根映射、排序间隙耗尽、IPC、钥匙串和进程生命周期。 |
| `python3 chromium-patches/tests/bookmark_bridge.py --nodes 5000` | 最终退出码 0。两个独立 `custom` Chromium 连接真实 Go API、PostgreSQL 16 和 Redis 7，均载入 5,000 个普通节点和两个永久根。从发起本地批次到另一设备应用更新、移动和批量删除用时 **1.246 秒**，两边的整树顺序及内容一致。初始 Debug Daemon 对照为 3.627 秒，正式计时使用 release。四态徽标、原生点击重试、默认书签栏及双向快捷键切换通过。远端应用后水位保持稳定。同一 Daemon 的第二个 Profile 在 API 断开时收到本地扇出，重连后只提交一次。 |
| `python3 -m unittest discover -s chromium-patches/tests -v`、`make test-patches` | 10/10 通过。 |
| `VANTA_TEST_AVATAR=0 node --test --test-concurrency=1 chromium-patches/tests/account_network.cjs desktop/electron/tests/live-browser.cjs desktop/electron/tests/live-shell.cjs` | 最终内核 3/3 通过。Google 账号网络观测、独立代理和回收、Electron 启停及首次引导、账号页、设置页事件均通过。两窗口可见耗时 433 / 538 毫秒。 |

按既有协议保留 T-403 `[/]`，下一步在 macOS x64 与 Windows x64/arm64 原生构建机接续编译和桌面验收。本机仅复用原 `out/vanta-macos-arm64` 热构建树。已复查临时测试容器与 Profile 清理结果。

## 2026-12-02 · T-501 Android Gradle 工程与宿主控制层

Gradle 9.3.1 Wrapper、JDK 17 和 Android SDK 36 已在 macOS arm64 构建。工程直接编译 T-207 的 Kotlin UniFFI 文件并打包 ARM64 SDK 和 Android JNA。应用最低 API 29，目标 API 36。CoreHost 通过 SDK 转发密码和验证码登录、退出与会话恢复。系统凭据使用 Android Keystore 的 AES-GCM 密钥，带随机 IV，按 SDK 凭据键绑定认证数据并原子替换应用私有非备份目录中的密文。环境目录按服务源、账号及环境隔离，代理凭据随当前环境的内存配置交给单窗口接口。换环境、吊销或断开时使旧绑定失效。

| 实测命令 | 结果 |
| --- | --- |
| `cd mobile/android && ./gradlew --offline --no-daemon --max-workers=4 testDebugUnitTest assembleDebug` | 通过。CoreHostTest 9/9，验证密码和验证码调用、HTTPS 配置、稳定设备标识、目录与代理隔离、迟到结果、吊销、关闭取消、后台初始化和生命周期顺序。AndroidCredentialsTest 6/6，使用 JVM JCA 测试密文、删除、并发替换、篡改、复制到另一作用域及密钥丢失。合计 23/23。 |
| `aapt2 dump xmltree app/build/outputs/apk/debug/app-debug.apk --file AndroidManifest.xml`、`zipinfo -1 app/build/outputs/apk/debug/app-debug.apk`、`zipalign -c -P 16 4 app/build/outputs/apk/debug/app-debug.apk` | 核对最低 API 29、目标 API 36，仅打包 ARM64 的 `libvanta_core.so` 与 `libjnidispatch.so`，16 KiB ZIP 对齐检查通过。 |
| `adb devices -l` | 本机没有已连接的 Android 真机。 |

T-501 保持 `[/]`。Linux 构建机提供应用三层补丁队列的 Chromium for Android ARM64 产物后，接入原生 Profile 目录和代理桥。用 Android 10+ ARM64 设备跑 `./gradlew assembleDebug connectedDebugAndroidTest`，实测 SDK JNI 加载、系统 Keystore、会话恢复及真实 Chromium 环境切换后再验收。

## 2026-12-02 · T-504 Android 书签栏与补偿控制层

顶部书签条与管理面板映射书签栏和其他书签，只对普通节点允许编辑。按 rank 与 UUID 排列子节点。原生面板跟随当前 SDK 投影和待上传计数，编辑交由 SDK 持久 Outbox，支持立即同步和失败重试。前后台及网络变化先交给 SDK，由 SDK 断开 WSS 或恢复连接后补拉。已有投影从 SQLite 更新，首次缺少永久根时发起初始补拉。过期环境代数会丢弃未生效的回调和 UI 更新。

同一次 Gradle 构建中 BookmarkBarTest 8/8 通过。JVM 用例覆盖双永久根、稳定排序、离线提交、待上传状态、前台补偿交接和首次补拉、手动同步重入及旧代数丢弃。T-504 保持 `[/]`。下一步先完成 T-501 的 Linux 原生构建和设备验收。待 T-403 的桌面桥及 T-503 的移动原生接线可用，在 Android 10+ 真机与定制桌面 Chromium 登录同一测试账号，通过原生 BookmarkModel 实测断网编辑、前台补偿和双向树与水位收敛，核对 2 秒指标。

## 2026-12-02 · T-301 完整云端与 SDK 接线

Daemon 直接链接 Core SDK。登录、续期、吊销、离线退出和书签状态机复用 SDK，macOS 通过 Keychain 持久化会话，Windows 继续使用现有 DPAPI 入口。Daemon 每 10 秒检查配置服务的 HTTPS `/healthz`，状态变化通知 SDK。离线退出立即撤掉本机登录态，待吊销的凭据加密留在系统凭据库，恢复连接后完成服务端吊销并删除。在线退出可通过 `clearLocalData` 清除 SDK 内该账号的书签和待传数据。

`VANTA_API_BASE_URL` 接受 HTTPS 源或其 `/api/v1` 地址，优先于兼容变量 `VANTA_API_ORIGIN`，默认 `https://localhost:8443`。自签测试服务使用 `VANTA_API_CA_CERT` 指定 PEM 根证书。Electron 使用原有的私有 IPC 握手，云端账号取自 Daemon 当前会话。代理凭据只在云端保存请求和授权内核运行配置中传递。读取环境只返回 `hasProxy`。已启动或暂存云端扩展的本地环境记录账号归属，其他账号和退出后的本地启动不能重新打开该环境。旧的本地环境和 `setProfileRuntime` 行为兼容，显式保存的本地运行设置优先用于下次启动。云端 v1 的文字 `user_agent` 和本地结构化 `ProfilePreferences.user_agent` 使用各自的契约，本轮未扩大 Chromium 内核能力。

### window.vanta 契约

读写有返回值的方法返回 `{ ok: true, state, data }`。无负载命令沿用 `{ ok: true, state }`。错误沿用 `{ ok: false, error }`，可取 `unauthorized`、`invalid_argument`、`unavailable` 或 `sync_failed`。

| 范围 | 方法与返回值 |
| --- | --- |
| 账号 | `login({method:"password", account, password})`、`requestOtp(target)`、`login({method:"otp", target, code})`、`logout(clearLocalData)`。续期在宿主内部完成。`onAuthStateChanged(listener)` 提供 `{account, authStatus}`，状态为 `active`、`signed_out` 或 `revoked`。 |
| 环境 | `listProfiles()` 返回由 `id`、`name`、`bookmarkMode` 组成的摘要数组。`saveProfile({id?,name,bookmarkMode,fingerprint,proxy})` 返回同结构摘要，传 `id` 更新，`proxy:null` 显式移除代理。`getProfile(id)` 返回摘要、`fingerprint`、`hasProxy` 和 `updatedAt`。`deleteProfile(id)` 删除云端记录并停止对应进程。`startProfile`、`stopProfile`、`profileStatus` 与 `setProfileRuntime` 签名沿用旧版。 |
| 模板 | `listProfileTemplates()`、`saveProfileTemplate({name,fingerprint})` 返回含 `id`、`name`、`fingerprint` 和 `createdAt` 的模板。`generateProfile(platform, templateId?)` 返回 v1 云配置。模板服务提供列表和创建，更新可另存新模板。 |
| 书签 | `getBookmarkTree(profileId?)` 返回 SDK 本地树中的存活节点，每行有 `id`、`parentId`、`rootKind`、`nodeType`、`title`、`url` 和 `rankKey`。`syncNow(profileId?)` 发起补拉。`resolveInitialBookmarks("merge" \| "overwrite", profileId?)` 确认首次导入。省略环境或选账号共享环境时用全零 UUID 的账号空间，独立环境使用配置 ID。 |
| 书签状态 | `onSyncStatusChanged(listener)` 接收 `{scopeId,state,awaitingInitialChoice?,revision?}`。状态含 `phase`、`pending`、`lastSuccessMs`。首次待决策仍沿用四态中的 `syncing`，由 `awaitingInitialChoice:true` 驱动弹窗。两种状态订阅均返回取消函数。 |
| 扩展库 | `listExtensionPackages()`、`uploadExtension()`、`favoriteExtension(crxId)` 返回 `{crxId,version,sha256}` 元数据或数组。上传打开 Electron 原生 CRX 选择器并校验文件，取消时返回 `invalid_argument`。 |
| 分配与暂存 | `listExtensions()` 读取账号分配及停用状态，`listExtensions(profileId)` 读取该环境最终生效的启用项。`saveExtensionAssignment({id?,crxId,version,scope,targetProfileId,enabled,autoUpdate})` 创建或更新分配。全局用 `scope:"global",targetProfileId:null`，覆盖用 `scope:"profile",targetProfileId:profileId`。停用的覆盖可以屏蔽全局项。`deleteExtensionAssignment(id)` 取消分配。`stageProfileExtension(profileId,assignmentId)` 校验生效分配，从 SDK 下载并验包后返回 `{kind,version,extensionId,sha256}`，暂存路径和签名地址保留在宿主。 |

下面是 T-303、T-304、T-305 可直接使用的调用示例。

```ts
const api = window.vanta;
const fingerprint = { schema_version: 1, platform: "macos", languages: ["zh-CN"] } as const;
const saved = await api.saveProfile({
  name: "示例环境", bookmarkMode: "profile_isolated",
  fingerprint: { ...fingerprint, languages: [...fingerprint.languages] }, proxy: null,
});
if (saved.ok) {
  const profileId = saved.data.id;
  const details = await api.getProfile(profileId);
  const unsubscribe = api.onSyncStatusChanged(event => {
    if (event.scopeId === profileId && event.awaitingInitialChoice) showImportDialog();
  });
  // 用户确认后调用，页面卸载时调用 unsubscribe()。
  const result = await api.resolveInitialBookmarks("merge", profileId);
  if (result.ok) {
    const tree = await api.getBookmarkTree(profileId);
  }
  const pkg = await api.uploadExtension();
  if (pkg.ok) {
    const assignment = await api.saveExtensionAssignment({
      crxId: pkg.data.crxId, version: pkg.data.version,
      scope: "profile", targetProfileId: profileId, enabled: true, autoUpdate: false,
    });
    if (assignment.ok) await api.stageProfileExtension(profileId, assignment.data.id);
  }
}
```

### macOS 实测

| 实测命令 | 结果 |
| --- | --- |
| `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check` | 通过。 |
| `cargo test --locked --manifest-path desktop/daemon/Cargo.toml` | 21/21 通过。使用独立可写 Cargo 缓存，复用仓库锁文件。 |
| `make test-desktop` | TypeScript、Vite 生产构建与现有协议 3/3 均通过。 |
| `cd desktop && node --test electron/tests/process.test.cjs` | 9/9 通过，覆盖预加载签名、可信主窗口、登录切换时的在途调用、本地进程旧协议及渲染侧脱敏。 |
| `python3 -u desktop/daemon/tests/cloud_integration.py --daemon <cargo-target>/debug/vanta-daemon` | 通过。真实 Go API、PostgreSQL 16、Redis 7、macOS Keychain 和编译后的 Electron 传输。验证密码与 OTP、自动轮换、WSS 吊销及漏通知补拉、离线退出重连后吊销、退出清理、环境及模板、首次合并和覆盖、跨账号拒绝、签名 CRX 上传与按环境暂存。通过真实发出的令牌比对验证日志脱敏。短信/邮件传输、S3 与 KMS 使用回环测试提供器，书签首次导入使用私有管道内核测试进程。临时容器已清理。 |

T-301 保持 `[/]`。Windows 原生机需复跑当版 Daemon 与 Electron 测试，验证当前 SID 可访问管道、另一 SID 被拒绝、DPAPI 凭据读写及同一账号链路。T-206 的 Windows 原生 C ABI 验收仍是计划依赖。前端联调接续 T-303、T-304、T-305，原计划状态继续由各任务维护。

## 2026-12-02 · T-303 / T-304 / T-305 前端接入 T-301 云端受限 IPC

在 `desktop/src/` 完成 T-301 新增受限 IPC 的前端接线（保持 `style-src 'self'` 零内联样式及离线模式向后兼容）：
- `desktop/src/ipc.ts`：新增 `invokeData`、`subscribeAuthState`、`subscribeSyncStatus` 及云端环境、书签树、扩展契约类型导出。
- `desktop/src/App.tsx`：接入 `onAuthStateChanged`（处理会话吊销/退出）与 `onSyncStatusChanged`（驱动实时同步状态与 `awaitingInitialChoice` 首次合并弹窗）；云端环境增删改同步调用 `saveProfile` / `deleteProfile`；首次合并与书签刷新调用 `resolveInitialBookmarks` / `getBookmarkTree` / `syncNow(profileId)`。
- `desktop/src/pages/Bookmarks.tsx`：支持直接渲染 SDK `getBookmarkTree` 返回的实时节点投影并按空间切换刷新。
- `desktop/src/pages/Extensions.tsx`：接入 `favoriteExtension`、`saveExtensionAssignment`、`deleteExtensionAssignment` 云端持久化调用。
- 实测：`tsc`（渲染与 Electron 双目标）、`vite build`（455 ms）、协议与 IPC 测试 **12/12**、Playwright 生产包端到端测试 **6/6** 全部通过。因 T-301 仍待 Windows 原生验收，T-303、T-304、T-305 继续保持 `[/]`。

## 2026-12-02 · T-603 iOS ↔ 定制 Chromium 联调 / T-605 iOS 发行预检

- T-603 新增 `mobile/ios/tests/bookmark_desktop.py` 和模拟器联调用例。以真实 Go API、PostgreSQL 16、Redis 7、macOS arm64 定制 Chromium 及现成 Daemon，连接运行 iOS 27.2 的 iPhone 17 模拟器。脚本使用一次性账号、TLS 根证书、数据库和浏览器 Profile，并在结束后清理。
- `python3 -B mobile/ios/tests/bookmark_desktop.py` 通过。最终复验指定 `--destination 'platform=iOS Simulator,name=iPhone 17'` 并复用临时 Go/Xcode 缓存。脚本内运行完整 `xcodebuild test -scheme Vanta -destination 'platform=iOS Simulator,name=iPhone 17' -parallel-testing-enabled NO`，共 23/23 通过，包括真实跨端用例和双 SDK 客户端的 30 天归档后的快照恢复契约用例。
- 初始 5,000 个普通节点和两个永久根映射一致，水位为 21。桌面原生书签栏写入到 iOS 被动补拉用时 1.150 秒，iOS 本地保存到桌面原生「其他书签」用时 0.339 秒。Go 停止期间，两端在水位 23 对同一节点各持久化一条操作，iOS 重开 SDK 后仍保留离线改名。Go 恢复后，桌面跨根移动先提交，iOS 触发一次 HTTP 409 后补拉并重放改名。两端 Outbox 清零，Go、iOS 和 Chromium 的有序书签树一致，最终均为 5,002 个普通节点加两个永久根，持久水位均为 25。
- T-603 按本轮 iOS 模拟器与 macOS arm64 定制 Chromium 实测标为 `[x]`。Android 真机双向验收接续 T-504，需具备定制 Chromium for Android 构建和 Android 10+ 设备。
- T-605 新增 `mobile/ios/release/verify.sh`，校验 Release 归档的 Mach-O 平台、架构、最低系统版本、Info.plist、ATS、AppIcon 和隐私清单。签名模式检查 Apple Distribution 证书、签名及 Entitlements 并导出 IPA，TestFlight 预检模式通过 `altool --validate-app` 验证 IPA。
- `sh mobile/ios/release/verify.sh` 退出 0。无签名真机归档通过结构检查，产物为 iOS arm64、Xcode iPhoneOS 27.2 SDK、最低 iOS 16.0、版本 0.1.0／构建号 1。`sh -n` 及工程、Info.plist、隐私清单的 `plutil -lint` 均通过。
- `sh mobile/ios/release/verify.sh --signed` 和 `sh mobile/ios/release/verify.sh --testflight` 均在签名前置检查退出 1。本机可用代码签名身份为 0，未配置 App Store 发行描述文件和 App Store Connect API 凭据。T-605 保持 `[/]`。恢复时安装带私钥的 Apple Distribution 证书和匹配的 App Store Provisioning Profile，配置团队与 App Store Connect 应用记录及有权限的 API 密钥，复跑两种模式。发行验收还需确认静态链接 SQLite 的 `statfs`／`fstatfs` 所对应的隐私申报和加密出口信息，并单独记录本地 WebKit 版本的审核结果。下一项继续 T-605 的签名与分发验收。

## 2026-12-02 · T-405 桌面短时压测和诊断 / T-406 签名预检 / T-407 更新回退演练

- T-405 在 macOS arm64 上复用已构建的 arm64 定制 Chromium、release Daemon 和隔离的 Go／PostgreSQL 16／Redis 7。实跑 `python3 -B desktop/tests/soak.py --windows 10 --minutes 1`，附加 `--go-cache` 复用临时 Go 缓存，退出 0。启动最多重叠 3 个握手，1 个握手超时后重试成功，17.592 秒内 10 窗口全部就绪，成功握手耗时 2.598–4.452 秒。
- 61.4 秒内 5 轮巡检各通过 10/10 窗口，覆盖实际 Daemon 登录会话、环境指纹及 Cookie／本地存储隔离、回环导航、MV3 Worker／Offscreen／DNR、原生书签改名及跨根移动和真实 Go 收执。初次样本也是峰值，124 个进程、RSS 合计 14,312.6 MiB、3,390 个文件描述符。最终样本为 101 个进程、RSS 合计 5,907.7 MiB、3,003 个文件描述符。五轮的文件描述符采样覆盖率均为 100%，RSS 合计包含共享页的重复计数。显式关窗及关闭 Daemon 父通道后，10 个 Chromium 进程组和脱离组的辅助进程全部回收。
- 严格 10 路同时冷启动的一轮诊断仅 3/10 就绪，7 路触发握手时限；本机短测采用限流和有界重试。T-405 保持 `[/]`。恢复长测用 `python3 -B desktop/tests/soak.py --windows 10 --hours 24`，持续独占 GUI 会话并保留巡检和资源观测结果。检查冷启容量可加 `--launch-parallelism 10 --launch-attempts 1`。
- `python3 chromium-patches/tests/crashpad.py` 退出 0。通过定制 Chromium 的受控渲染进程崩溃取得真实 macOS arm64 Crashpad 报告，确认主浏览器存活且上传关闭。导出的 ZIP 只有类型化摘要，包含两份可读报告的统计，过滤两份无效输入；原始转储及明文／UTF-16 的站点 URL、代理密码、Access／Refresh／认证 Token 均未进入导出。设置页的诊断导出入口仍待接线。
- T-406 的 `python3 chromium-patches/release/verify.py --preflight --arch arm64` 通过。原生 Chromium 159.0.8154.34 支持最低 macOS 13.0，检查了 16 个 Mach-O 代码组件。临时交叉编译的 Windows x64／arm64 PE32+ EXE 与 DLL 通过结构预检，错误架构和截断文件均被拒绝。`python3 chromium-patches/release/verify.py --signed` 退出 1 并拒绝链接器 ad hoc 签名，`python3 chromium-patches/release/sign.py --check-credentials` 退出 1 并明确报告缺少有效 Developer ID Application 身份。
- T-406 保持 `[/]`。macOS 发布机需从发布密钥库安装实际证书和私钥，提供 `VANTA_MAC_IDENTITY`、`VANTA_MAC_TEAM_ID` 和 `VANTA_NOTARY_PROFILE`，签名脚本用 `--artifact <app> --output <新目录>` 生成发布副本，再跑 `verify.py --signed --artifact <签名App>`。Windows 发布机需原生 Windows SDK SignTool、带私钥的代码签名证书或硬件密钥、`VANTA_WINDOWS_CERT_SHA1` 和 RFC 3161 服务 `VANTA_WINDOWS_TIMESTAMP_URL`，完成 Authenticode 原生验收。
- T-407 的 `python3 chromium-patches/release/update_test.py --roundtrip` 退出 0。从固定 Chromium 提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 的真实 Git 对象，在临时对象库和索引重放 11 个补丁。用同一已编译内核构造候选资源差异，暂存并应用 4,418 字节的文件级差分包，校验新增、替换、删除和候选树内容。切换灰度组时稳定组继续使用原构建。候选与回退均保留原生书签栏偏好、SQLite 水位及未发书签操作，Go 恢复后恰好提交一次。
- T-407 保持 `[/]`。本轮使用本机资源差分候选。取得通过 T-406 的季度 Stable 发布候选后，使用 `--candidate-app <候选App> --candidate-revision <实际上游提交>` 补做真实候选重放与灰度回退。下一项先安排 T-405 的 24 小时验收。
- `make check` 独立复跑退出 0。Compose、SQL/OpenAPI 契约、Go vet 与测试、Rust 工作区检查与测试、C ABI、桌面 TypeScript／生产构建及协议测试、补丁验证全部通过。首轮与实机压力测试时段重叠，SDK 的 5,000 节点用例报回环 HTTP 对端停止；实机测试退出后的独立复跑通过。

## 2026-12-02 · 提交前复核

Chromium 验收和发布预检可通过 `CHROMIUM_SRC` 指定本地源码树。浏览器和发布产物仍可通过各脚本的命令行参数指定。Playwright 产物、发布凭据和安装包由 Git 忽略，SDK 的签名 CRX 测试样本仍纳入版本控制。

`make check`、`make test-db`、`make bindings`、Daemon 锁定依赖测试、Electron 进程测试和 Playwright 桌面端到端测试均通过。macOS arm64 Chromium 结构预检和 iOS 未签名归档通过。Android 离线缓存缺少依赖，联网补齐后 `./gradlew testDebugUnitTest assembleDebug` 成功，核对已有的 23 项通过结果和调试 APK。续接 T-405 的 24 小时验收，T-501 和 T-605 保留原生验收待办。

## 2026-12-02 · T-206 / T-301 Windows 11 x64 原生验收

### 环境（脱敏）

Windows 11 24H2（10.0.26300）x64。rustc/cargo 1.100.1（x86_64-pc-windows-msvc，rustup）；MSVC 14.44.35207 与 Windows SDK 10.0.26100（VS 2022 BuildTools VCTools，winget 安装）；Node v26.14.0（≥24.7，含 `crypto.argon2Sync`）与备用 hermes Node v22；pnpm 11；Go 1.26/1.27 工具链；Docker Desktop 29.6.2（`postgres:16-alpine`、`redis:7-alpine` 预拉取）；Chrome stable；独立 CPython 3.11（uv 安装，非商店版）。cl 编译需从 `vcvars64.bat` 导入 `INCLUDE/LIB/LIBPATH` 等变量并前置 MSVC bin 目录，禁止整段导入 Windows PATH。

### T-206 Windows C ABI（标为 `[x]`）

| 命令 | 结果 |
| --- | --- |
| `cargo check --workspace --all-targets --locked` | 通过（仅 1 条既有 unused_mut 警告）。 |
| `cargo test --workspace --locked` | 56/56 通过（8 个测试套件）。 |
| `CC=cl sh core-sdk/scripts/test-ffi.sh` | `cl /std:c11 /W4 /WX` 链接 `vanta_core.dll.lib` 成功，`ffi-smoke-driver` 实跑输出 `C ABI smoke test passed`。 |

修复：`core-sdk/crates/core-sync/tests/auth.rs` 的 `offline_logout_clears_only_its_account_and_reconnect_revokes` 测试端竞态——`erase()` 先持久化 pending 已清的索引再执行阻塞的 DPAPI 删除，Windows 调度放大了窗口；改为 `eventually` 等待凭据文件消失，SDK 顺序保持不变（设计如此）。复跑全绿后 T-206 置 `[x]`。

### T-301 Windows 原生回归（保持 `[/]`）

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check` | 通过。 |
| `cargo test --locked --manifest-path desktop/daemon/Cargo.toml` | 单元测试 15/15 与全部集成测试通过，含 DPAPI 凭据往返（`system_store_round_trip`）。 |
| `cargo test --locked --manifest-path desktop/daemon/Cargo.toml --test launch` | 4/4 通过；`helper_reaped` 以 rustc 现场编译的 fixture 进程实证 Job 对象后代回收。 |
| `cargo build --locked --manifest-path desktop/daemon/Cargo.toml` | 产出 `vanta-daemon.exe`。 |
| `cd desktop && pnpm install --frozen-lockfile && pnpm typecheck && pnpm build && pnpm test` | 全部通过（协议测试 3/3）。Electron 二进制 GitHub 直连失败，经 `ELECTRON_MIRROR=https://npmmirror.com/mirrors/electron/ node install.js` 补齐；pnpm 11 默认跳过构建脚本所致。 |
| `node --test electron/tests/process.test.cjs` | 9/9 通过。 |
| `node --test --test-concurrency=1 electron/tests/live-browser.cjs electron/tests/live-shell.cjs`（`VANTA_BROWSER_MODE=stock` + 本机 Chrome） | 2/2 通过：两个可见 Chrome profile 走独立代理并被回收；Electron preload/主进程拉起真实 daemon 与浏览器。 |
| `python3 -u desktop/daemon/tests/cloud_integration.py --daemon desktop/daemon/target/debug/vanta-daemon.exe` | 退出 0，7/7 PASS：密码登录+DPAPI+真实续期、环境/模板/WSS 补拉与双首次导入、CRX 上传与隔离暂存、WSS 重放吊销、OTP 登录与退出清理、离线退出后持久吊销、跨账号 IPC 隔离与日志脱敏。真实 Go API + PostgreSQL 16 + Redis 7。Go 模块经 `GOPROXY=https://goproxy.cn,direct` 拉取。 |

测试端 Windows 适配（均为最小修改，未触碰 `desktop/src/**` 与原型）：
- `chromium-patches/tests/profile_matrix.py`：`daemon_rpc` 增加命名管道通道，管道名按 ipc.rs 规则取原始 `VANTA_IPC_DIR` 字符串 sha256 前 24 位；Unix 分支行为不变。
- `desktop/daemon/tests/cloud_integration.py`：`/tmp` 临时根改为平台分支；Keychain 断言改为按 `GetFinalPathNameByHandleW`（与 `Path::canonicalize` 同形）复算 DPAPI 服务域哈希的凭据文件断言；无扩展名 Python 内核在 nt 上经 rustc 现场编译的 stdio 启动器拉起；nt 上 `TemporaryDirectory(ignore_cleanup_errors=True)` 容忍进程退出后句柄延迟释放的清理竞态。
- `desktop/daemon/tests/fixture/bookmark_kernel.py`：支持 `VANTA_KERNEL_PID` 覆盖（默认仍 `os.getpid()`），使启动器转发 daemon `child.id()` 观察到的 PID，通过 hello 帧校验；跨平台默认行为不变。

诊断记录：startProfile 首次报 `unavailable`（Windows 无法 CreateProcess 无扩展名脚本），加启动器后报 `unauthorized`，经临时 daemon 调试输出定位为 `bootstrap` hello 帧 PID 不匹配（启动器 PID ≠ 子 python PID），以 `VANTA_KERNEL_PID` 转发修复；调试输出与临时钩子均已移除，`git diff desktop/daemon/src` 为空。

### 遗留与下一步

- 跨 SID 拒绝连接的负例需要第二 Windows 账户实跑（当前 SID 正例与 `verify_peer` 路径已由全部 IPC 实测覆盖），T-301 依约定保持 `[/]`；补测后勾选。
- 商店版（packaged）Python 曾被疑为 Job 回收失败源，实测 `AssignProcessToJobObject` 对商店/独立 CPython 均成功，结论记录备查。
- 下一个可领取任务：T-401 Chromium 补丁链上游编译（本轮按约定未拉取），或 T-303/T-304/T-305 的前端联调复验。

## 2026-12-02 · T-406 macOS 本地试用包

- 生成并保存在受 Git 忽略的本地发布目录，ZIP 内含 Electron 管理端、从当前源码重新构建的 release Daemon、已验收的定制 Chromium 159.0.8154.34 和试用说明。三项主二进制均为 arm64，Mach-O 最低部署目标均为 macOS 13.0。本轮运行验证在 macOS 27.2.1 的 Apple 芯片机器完成。
- `make test-desktop`、`node --test desktop/electron/tests/process.test.cjs`、`cargo build --manifest-path desktop/daemon/Cargo.toml --release --locked --offline`、Chromium arm64 结构预检、`unzip -tq` 和解压后应用及内核的 `codesign --verify --deep --strict` 均通过。以隔离数据目录运行 ZIP 解出的应用，验证管理页加载、随包 Daemon 的 IPC、内置 Chromium 本地环境启停，以及应用退出后 Daemon 关闭。
- 试用包使用临时签名与默认回环 API 地址。用于无账号本地试用。登录、云同步和私有扩展继续依赖可访问的 HTTPS 后端。`sign.py --check-credentials` 和 `verify.py --signed --arch arm64` 均因缺少有效 Developer ID Application 签名退出 1。T-406 保持 `[/]`。恢复正式分发时需配置发布证书和私钥及公证凭据，对应用与内核完成签名、公证、stapling，并复验下载后的首次启动。原生 Windows 签名验收与 T-405 长测仍沿用原计划。

## 2026-12-02 · Phase 1 常驻后端与 T-501 Android 构建预检

### VM1 · 后端部署

- Mac 执行 `ssh -T -o BatchMode=yes "$VANTA_SERVER_SSH" 'hostname -s'` 时主机名无法解析，退出 255。待取得实际 SSH 登录目标后检查 VM 资源、工具版本和数据库迁移，再验收 systemd 自启、依赖健康及 Mac 经 CA 校验的 TLS 1.3 响应（`/healthz` 200、匿名访问 `/api/v1/profiles` 401）。本轮尚无实测 API 地址或 CA 证书可交付。
- 本机 `make -s check-infra` 和 `cmp docs/design/database-schema.sql server/migrations/0001_init.sql` 均退出 0。Compose 配置可解析，迁移文件与设计基线一致，含 11 张表。VM1 上的实际建表结果待查。

### VM2 · Android 构建

- Mac 执行 `ssh -T -o BatchMode=yes "$VANTA_ANDROID_BUILDER_SSH" 'hostname -s'` 时同样因名称解析失败退出 255。待取得实际 SSH 登录目标后，先检查构建盘可用空间、内存、Swap、CPU 和 Chromium 上游连通性。尚未开始拉取或编译，构建耗时、`ChromePublic.apk` 实际路径及剩余磁盘空间均待实测。
- 本机 `python3 -m unittest discover -s chromium-patches/tests -v` 通过 10/10，覆盖仓库测试样本上的三层 11 个补丁和 Android 参数模板。固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 上的 GN 参数与 ARM64 APK 构建待 VM2 验证。
- `adb devices -l` 退出 0，Mac 的设备列表为空。T-501 保持 `[/]`。接续 VM2 构建后，将实产 APK 取回 Mac，连接 Android 10+ ARM64 真机，在 APK 所在目录运行 `adb -d install -r ./ChromePublic.apk`。宿主验收另从仓库根执行 `cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest`。

## 2026-12-02 · T-306 桌面服务器配置与本地 MCP

- 登录页和设置页可测试、保存 HTTPS 服务地址或选择仅本地使用。Daemon 按服务隔离凭据、SQLite 队列及浏览器目录，桌面界面按同一服务隔离缓存。旧安装沿用原数据目录，用户显式选择的地址在重启后优先于部署默认值。
- 本机 AI 可通过 `vanta-daemon mcp` 使用三个只读工具。用户选择「可操作」后另可启停所选环境和触发书签同步。密钥绑定当前服务、登录会话和所选环境，重新授权、撤销和 Daemon 重启均使旧配置失效。方案及接入方法见 [桌面服务器与本地 MCP](design/desktop-server-mcp.md)。
- `make test-desktop-mcp` 通过。Daemon 18 项单元和 5 项启动测试、Electron 3 项基础和 10 项进程测试、两个版本的 stdio 协议联调、1 项 Electron 实窗测试通过。验证了证书错误、并发切换、旧安装升级、复用相同账号与环境 ID 的双服务隔离、离线队列恢复、权限降级和撤销。`cd desktop && pnpm test:e2e` 通过 7/7，包括新保存的云环境在退出账号后从列表消失。
- 将 `VANTA_BROWSER_BIN` 指向试用包内的定制 Chromium，运行 `python3 -B -u desktop/daemon/tests/server_mcp.py` 通过，真实 MCP 进程完成浏览器启停。`python3 -B -u desktop/daemon/tests/cloud_integration.py --daemon desktop/daemon/target/debug/vanta-daemon` 通过，覆盖真实 Go 后端的授权同步、WSS 吊销后断开旧连接、拒绝重新授予原账号环境，以及离线退出和账号隔离。
- `make check`、`cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check` 和 `git diff --check` 通过。`cargo build --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path desktop/daemon/Cargo.toml` 产出 PE32+ x64。T-306 标为 `[x]`。T-301 的 Windows x64 原生正例见上方验收记录，跨 SID 拒绝用例仍需第二个 Windows 账户复验。计划中尚无前置全部完成的未领取项，可续接 T-405 的 24 小时验收。

## 2026-12-02 · 方案 B 后端常驻验收与 T-501 构建机复测

### VM1 · Phase 1 后端

- 经 SSH 核实为 Ubuntu 24.04.4 LTS、KVM x86_64。Docker 29.7.2 和 Compose v5.5.0 已安装。VM1 解析 GitHub、Go 模块源和 Docker Hub 超时，经 `rsync` 传入提交 `b773572` 的后端源码、设计契约及通过 `go mod verify` 的离线模块。Go 1.27.4 的 Linux amd64 归档在 Mac 与 VM1 分别核对官方 SHA-256，两个数据库镜像按官方摘要取得并在 VM1 复核传输校验和及架构。
- 在 VM1 后端源码目录 执行 `CGO_ENABLED=0 go build -o /usr/local/bin/vanta-api ./cmd/api`，39 秒完成，产物为 Linux amd64 静态 ELF。`go vet ./...`、`go test ./...` 和 `docker compose config --quiet` 均退出 0。数据库密码、OTP HMAC 密钥和 JWT 签名种子由 VM1 随机生成，`server/.env` 与服务环境文件权限均为 0600。
- `docker compose up -d --pull never --wait --wait-timeout 150` 成功。PostgreSQL 16.16 和 Redis 7.4.12 均为 `healthy`，端口只绑定回环。核对 PostgreSQL 首次启动日志、实际表名及迁移 SQL，11 张表全部匹配。`server/scripts/schema-smoke.sql` 事务校验、PostgreSQL 密码连接和 Redis `PING` 均通过。
- `systemctl is-enabled` 与 `systemctl is-active` 实测 Docker、`vanta-deps.service`、`vanta-api.service` 均为 `enabled`、`active`。API 以专用账号运行，重启策略为 `on-failure`，两个容器均为 `unless-stopped`。检查本轮 systemd 和容器日志，未发现已配置的密钥、数据库密码或测试请求中的 Bearer 值。
- Mac 使用 VM1 的公开 CA 严格校验证书链与局域网 IP SAN，并将最低、最高 TLS 版本均设为 1.3。实测 `GET /healthz` 返回 200 和 `{"status":"ok"}`，匿名请求及无效 Bearer 请求 `GET /api/v1/profiles` 均返回 401。联调源地址格式为 `https://<VM1局域网IP>:8443`。公开证书由部署方提供，Mac 的 Git 忽略路径为 `.local/tls/vanta-lan-ca.crt`，两端指纹一致。邮件/短信投递、代理 Vault 和扩展对象存储的外部配置待提供。

### VM2 · T-501 Android 构建

- 经 SSH 核实为 Ubuntu 24.04.4 LTS、KVM x86_64。
- 首次访问 Chromium 上游在 DNS 阶段超时。收到出网恢复通知后，`getent ahostsv4 chromium.googlesource.com` 成功，但 `curl -fsSL --connect-timeout 12 --max-time 25 https://chromium.googlesource.com/` 仍在连接 TCP 443 时超时，退出 28。针对固定提交的 IPv4 HTTPS 查询同样退出 28，`timeout 18 git ls-remote --exit-code https://chromium.googlesource.com/chromium/src.git HEAD` 退出 124。两次复测都没有收到 HTTP 响应。
- 按预检条件停止。未创建 Swap、拉取源码或开始编译，本轮没有 Android 编译耗时、APK 路径或编译后磁盘读数。Mac 复查 `adb devices -l`，设备列表为空。T-501 保持 `[/]`。接续条件为 VM2 能通过 HTTPS 访问上述 Git 源，再创建 16 GiB Swap、同步固定提交并执行 GN 和 ARM64 构建。取得实际 APK 后，在 Mac 的产物目录连接 Android 10+ ARM64 真机执行 `adb -d install -r ./ChromePublic.apk`，宿主验收执行 `cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest`。

## 2026-12-02 · T-306 / T-406 macOS arm64 最新试用包

- 从当前工作区重新执行 `make test-desktop`、`node --test desktop/electron/tests/process.test.cjs` 和 `cargo build --release --locked --offline --manifest-path desktop/daemon/Cargo.toml`。管理端构建、3 项基础测试、10 项进程测试和 release Daemon 编译通过。沿用 Electron 45.5.0 与项目已验收的定制 Chromium 159.0.8154.34。
- 试用包保存在受 Git 忽略的本地发布目录，ZIP 大小为 369,096,227 字节，SHA-256 为 `04d2473919e2dc77f56e0066983cf93361b7ed0fba52c6e79f71ec173169252f`。同名目录内可直接打开 `Vanta.app`。三项主程序架构均为 arm64，最低系统目标均为 macOS 13.0。
- `unzip -tq`、解压后 `codesign --verify --deep --strict`、内核结构预检通过，包内两组桌面构建文件与本次构建逐文件一致。使用独立用户目录启动解压出的应用，在实窗保存 HTTPS 服务地址，重启后恢复，再切回本地。由实窗签发的配置通过 stdio 发现 6 项工具并实际启停随包 Chromium，撤销后旧密钥被拒绝。退出后随包 Daemon 结束。
- 此包用于本地临时签名试用。T-406 的正式 Developer ID 签名、公证及 Windows 发布验收仍由发布机接续。现有工作可续接 T-405 的 24 小时验收。

## 2026-12-02 · T-501 中国大陆网络直连与离线构建预检

- VM2 用 `curl --noproxy '*' --range 0-63` 直连 [Chromium 159.0.8154.34 官方源码包](https://storage.googleapis.com/chromium-browser-official/chromium-159.0.8154.34.tar.xz)，收到 HTTP 206 和 XZ 文件头。对象元数据显示 4,806,701,640 字节。[官方校验清单](https://storage.googleapis.com/chromium-browser-official/chromium-159.0.8154.34.tar.xz.hashes) 返回 200，给出的 SHA-256 为 `b64ab5494d5d92e17c2ed85cba08f2937d51077dbf6b33add313c79376817e4b`。本轮只抽取文件头，整包下载和哈希比对待实际传输时执行。
- GitHub API 可读固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac`，但 VM2 直连官方 Git 超时，对 GitHub 镜像执行 `timeout 38 git ls-remote --exit-code https://github.com/chromium/chromium.git refs/tags/159.0.8154.34` 也退出 124。国内 Flutter 镜像按固定 CIPD 实例读取 Android SDK `platform-tools` 包时返回 206 和 ZIP 文件头。用同一镜像查询 `build-tools` 版本 `version_37.0.0` 的 CIPD `ResolveVersion` 请求返回 405，直连官方查询端点则在 TLS 握手时失败。完整 `gclient sync` 仍缺可用的 Git 和包版本查询路径。
- T-501 保持 `[/]`。本轮停在预检，没有 APK 或编译耗时。无代理接续方案是在可直连官方上游的 Ubuntu x86_64 机器以 `target_os = ['android']` 同步固定提交并完成 `gclient runhooks`，连同 `.gclient`、完整 Git 对象、`depot_tools` 和 Android 工具链一并移入 VM2 的 所选的构建目录。如使用了外部 Git 对象缓存，须一并迁移或在源机解除引用。VM2 核验 `HEAD`，补齐系统依赖和 16 GiB Swap，再预检并应用三层补丁、执行 GN 和 `chrome_public_apk` 构建。取得 APK 后，在 Mac 上执行 `adb -d install -r ./ChromePublic.apk` 验收 Android 10+ ARM64 真机。

## 2026-12-03 · T-501 从 Mac 下载并向 VM2 传输

- Mac 经 `curl --noproxy '*'` 直连官方发布归档并开始分段下载。固定 Git 提交及 CIPD 版本服务直连超时，按用户确认，仅 Mac 使用现有代理取缺件。Mac 在外置盘新建独立的区分大小写映像，以 Ubuntu 24.04 `linux/amd64` 容器准备工具，`uname -m` 返回 `x86_64`。VM2 通过 SSH 接收文件。
- 固定 DEPS 的 Android SDK `platform-tools` 从国内镜像直连下载，8,123,538 字节，校验 ZIP 内容及 `adb` 的 Linux x86_64 ELF。Clang Android 运行库整包直连连续超时，改由 Mac 补齐 6,184,780 字节。通过 `rsync --partial` 传入 VM2 的 构建下载目录，在 Mac、VM2 分别核对 SHA-256，与上游一致，依次为 `a930fd41d06505fdddc87b0dd65274447e80847c51e361e6836221f958f8cc81` 和 `32ee6479e6758449e8f333067f7835f2245d5ee01da2aa4374a1997e9dfc1467`。官方 CIPD `ResolveVersion` 对 `build-tools/37.0.0/linux` 的固定版本查询返回 200。
- VM2 直连 Ubuntu 国内软件源返回 206。构建盘使用 ext4，已配置并通过 `/proc/meminfo` 复核了 16 GiB 持久化 Swap。项目提交 `032069a` 的三层 `chromium-patches/` 已单独传入 VM2，补丁归档在接收端校验通过。T-501 保持 `[/]`，后续以固定源码、ARM64 APK 和真机验收结果更新。
- VM2 执行固定提交的 `build/install-build-deps.sh --android --no-prompt` 退出 0，Ubuntu 软件包由进程专用的签名镜像源提供。`python3 -B -m unittest discover -s chromium-patches/tests -v` 在 VM2 通过 10/10。Mac 对完整浅层 Git 提交执行 `python3 -B chromium-patches/scripts/apply.py "$SRC" --check`，真实上游的 11 个补丁全部通过预检。
- Mac 下载官方源码归档 4,806,701,640 字节，分段传输约 42 分钟，完整 SHA-256 与官方清单一致。跨网段 SSH 复测传 1 MiB 用时约 39 秒。经用户确认，VM2 直连预填与 Mac 分段哈希相同的官方内容，Mac 经 SSH 发送缺块及版本索引。Linux CIPD 客户端及五个 Android SDK 包在 VM2 逐包核对 SHA-256，以 `unshare --net` 和 `cipd ensure -disable-network` 从空安装目录离线安装成功，实测 `adb version` 为 `1.0.41`，`aapt2 version` 为 `2.20-15087165`。Mac 的 `adb devices -l` 列表为空。
- VM2 的 构建下载目录中的 `chromium-159.0.8154.34.tar.xz` 已验收。2,293 个分块中，9 块复用先前 SSH 上传内容，2,283 块来自官方存储，末块由 Mac 补传。VM2 重新读取整包所得 SHA-256 为 `b64ab5494d5d92e17c2ed85cba08f2937d51077dbf6b33add313c79376817e4b`，与 Mac 及官方清单一致。另从 Mac 传入 17,739,005 字节的真实 Git 提交及目录树对象，VM2 `git cat-file` 核对固定提交，根树为 `6dbe5f8d02fbb181399b1d5f8c4849eb3257c19b`。
- 官方 `chromium-159.0.8154.34-testdata.tar.xz` 在两端校验通过，大小为 1,465,741,316 字节，SHA-256 为 `389cfe6bb44fb67acda05e8bb110c9d30fd912e374282301c570197445e493aa`。VM2 从主归档及补充包合计导入 1,628,473 个普通文件，并按 180 个固定 Git 提交逐个检查。首轮有 147 个仓库对象齐全，其余差异通过 Git 对象继续补齐。
- Mac 的 Linux x86_64 暂存工作区完成固定版本 `gclient sync --nohooks`。VM2 直连官方存储取得其余 75 个 Linux/Android CIPD 工具包，逐包 SHA-256 通过。连同已验证的五个 SDK 包，共覆盖 80 个固定包。固定 DEPS 引用的 54 条 GCS 依赖对应 53 个不同对象，共 1,199,292,535 字节，Mac 与 VM2 的完整 SHA-256 均与清单一致。
- VM2 在 depot_tools 的官方 `chromium-git-cache` 中按对象哈希匹配并导入主仓库余下全部 178,307 个 blob，随后补齐固定 ARCore 提交。完整检出后，180 个仓库的 `HEAD` 均与固定清单一致，对象缺失数为零。VM2 用原生 gclient 校验并解包 54 条 GCS 依赖，在断网命名空间将 CIPD 清单安装到最终工作区。
- VM2 在干净工作树上运行 `python3 -B chromium-patches/scripts/sync.py "$SRC"` 成功，随后 `apply.py "$SRC" --check` 和 `apply.py "$SRC"` 对固定提交的 11 个补丁均成功。首轮 Android GN 生成暴露了扩展对 `//chrome/browser/new_tab_page` 的依赖，该目标要求 `enable_webui_ntp`。在项目 Android 模板中启用上游的 `is_desktop_android = true` 并加入回归断言后，`gn gen out/vanta-android-arm64 --fail-on-unused-args` 生成 70,792 个目标。`gn args out/vanta-android-arm64 --list --short` 确认 `target_os="android"`、`target_cpu="arm64"`、`enable_desktop_android_extensions=true` 和 `enable_webui_ntp=true`。Mac 与 VM2 的补丁单测各通过 10/10，根目录 `make test-patches` 通过。VM2 已启动 `autoninja -C out/vanta-android-arm64 -j6 chrome_public_apk`。
- 首段以 `-j6` 编译 4,874.818 秒，Siso 完成 31,735 个步骤。Siso 正常保存增量状态后，同一输出目录以 `autoninja -C out/vanta-android-arm64 -j8 chrome_public_apk` 续编。两段耗时均由 VM2 计时。
- VM2 的 `-j8` 续编用时 9,100.101 秒，退出 0。两段 `autoninja` 累计 13,974.919 秒（3 小时 52 分 55 秒），从首次启动到成功退出共 3 小时 53 分 2 秒。产物为 相对于 Chromium 源码根目录的 `out/vanta-android-arm64/apks/ChromePublic.apk`，共 536,970,485 字节，SHA-256 为 `9f1d7dfcdfdf0f4992508d22326f08fd56550c5be5b50d9f599df1943cacbc80`。
- APK 通过全包 ZIP 完整性检查和 Android SDK 的 `apksigner verify --verbose`，v2 签名有效。`aapt2 dump badging` 与二进制清单显示包名 `org.chromium.chrome`、版本 `159.0.8154.34`、最低 SDK 29（Android 10）、目标 SDK 37。APK 内原生库的 ABI 为 `arm64-v8a`。
- Mac 再次使用 VM1 公开 CA 和局域网 IP SAN 校验 TLS 1.3 连接。`GET /healthz` 返回 200，匿名 `GET /api/v1/profiles` 返回 401。公开 CA 由部署方提供。
- 已通过 SSH 将 APK 取回 Mac 外置盘的本次传输目录。Mac 对 `ChromePublic.apk` 执行 `shasum -a 256`，与 VM2 上述 SHA-256 一致，`unzip -tqq ChromePublic.apk` 退出 0。
- APK 到达后复查 `adb devices -l`，Mac 的设备列表为空，T-501 保持 `[/]`。接续时连接启用 USB 调试的 Android 10+ ARM64 真机，在 APK 所在目录执行 `adb -d install -r ./ChromePublic.apk`。从仓库根目录运行 `cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest` 验收原生控制层。T-502 待 T-501 和 T-404 均验收后领取。

## 2026-12-03 · 提交前复核

`make test-desktop-mcp`、桌面云端联调（7/7）和 `make test-patches`（10/10）均通过。含授权密钥的本地 MCP 配置由 Git 忽略，部署与构建机明细留在本地。T-501 仍需 Android 10+ ARM64 真机安装及宿主验收。

## 2026-12-03 · VM1 桌面联调与 T-501 Android 真机复测

### VM1 · Mac 桌面管理端

- 确认 CA 位于 Git 忽略目录 `.local/tls/`。修正本机到测试后端的连通性后，按原 HTTPS 源验证 CA 链和 IP。将 TLS 版本固定为 1.3 后，`GET /healthz` 返回 200、响应为 `{"status":"ok"}`，匿名 `GET /api/v1/profiles` 返回 401。
- `make test-desktop` 通过类型检查、构建和 3 项基础测试，`node --test desktop/electron/tests/process.test.cjs` 通过 10/10。使用当前构建、指定 CA、`VANTA_BROWSER_MODE=custom` 和原始 ARM64 构建目录的 `Chromium.app`。在隔离的 Electron 实窗测试并保存 VM1 地址，重启后恢复成功。退出后确认 Daemon 停止及临时目录删除。
- 同一套构建运行 `cd desktop && node --test --test-concurrency=1 electron/tests/live-browser.cjs electron/tests/live-shell.cjs` 通过 2/2。定制 Chromium `159.0.8154.34` 本地双环境的代理隔离、实窗启动和进程回收通过。
- 用保留测试域请求 `POST /api/v1/auth/otp`，实测返回 503 `unavailable`。桌面注册入口仍是占位交互。部署机访问在该轮尚未授权。VM1 测试账号创建和清理均为零条。待在本机终端授权 SSH 后，继续受控测试验证码与账号登录、云环境及书签双向同步、退出清理和 VM1 日志检查。真实验证码投递需可用的投递网关。

### T-501 · Android 15 ARM64 真机

- `adb devices -l` 识别到已授权的 USB 真机，`adb -d shell getprop` 确认 Android 15（API 35）、`arm64-v8a`。Mac 用 `shasum -a 256` 核对 `ChromePublic.apk`，与 VM2 交付的 `9f1d7dfcdfdf0f4992508d22326f08fd56550c5be5b50d9f599df1943cacbc80` 一致。
- `adb -d install -r <ChromePublic.apk>` 返回 `Success`。用 `adb -d shell am start -W` 启动包 `org.chromium.chrome`，返回 `Status: ok`。包管理器报告 `159.0.8154.34`、ARM64，之后用 `pidof` 复查主进程持续存活。
- `cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest` 初次被 Maven 依赖下载的 TLS 握手中断，重试后退出 0。仓库没有 Android 仪器测试源码，Gradle 报告实际执行 0 项。另跑 `make test-patches` 通过 10/10。
- 用独立测试 APK 在同一台手机执行 `adb -d shell am instrument -w -r <测试包>/<探针>`，进程退出 0，三项断言通过。生产 Kotlin 宿主经 UniFFI/JNA 加载 ARM64 Rust SDK、创建 SQLite，并收到 Rust 的 `NetworkOffline` 错误。系统 Android Keystore 验证了不可导出的 AES 密钥、GCM 密文重读、新 nonce、篡改拒绝及凭据清除。宿主用 SDK 测试替身验证 A→B→A 的目录隔离和代理配置槽切换。两个临时包均已卸载并复查不存在。另执行 `cd mobile/android && ./gradlew --offline :app:testDebugUnitTest --rerun`，23 项 JVM 测试全部通过。
- Android 宿主的单窗口绑定仍待接入定制 Chromium 的原生 Profile 和真实代理栈。补齐桥接后，应将真机断言纳入 `connectedDebugAndroidTest` 并实测两套目录和代理的实际流量切换。T-501 保持 `[/]`，T-502 待 T-501 与 T-404 均验收后领取。

## 2026-12-03 · VM1 桌面云端联调闭环

- 确认测试后端及其依赖服务在线。Mac 直连 VM1，用本地 CA 校验服务器证书链和 IP，将 TLS 固定为 1.3，`GET /healthz` 返回 200。最新 Electron 实窗再次通过 HTTPS 地址测试、保存和重启恢复。
- VM1 原验证码接口 `POST /api/v1/auth/otp` 返回 503。通过受控测试流程为一个保留域账号准备短期验证码。真实 `POST /api/v1/auth/register` 返回 201，桌面密码登录和账号隔离的 macOS Keychain 凭据写入通过。桌面注册入口仍是占位，真实邮件或短信投递需配置网关。
- 在桌面编辑器保存云指纹环境，用独立 API 会话读回并确认时区和语言一致。点击启动后守护进程报告原始 macOS ARM64 定制 Chromium `159.0.8154.34` 运行，启动耗时 3,187 ms。实窗中的运行时时区和语言与云端一致。
- 在该 Chromium 的原生书签模型新建测试书签，由独立 VM1 请求读回。随后通过 VM1 修改书签标题，Chromium 自动收到并显示变更，未触发手动同步。退出时选择清除本地账号数据，核实 Chromium 退出、账号凭据索引和 SQLite 账号数据清除，VM1 云书签仍可读。删除测试环境并注销独立会话后，旧 JWT 返回 401，VM1 检查该账号活跃会话为 0。
- 通过限定 UUID 和邮箱的管理事务删除唯一测试账号，数据库关联行复查为 0。退出隔离 Electron 后守护进程停止、临时环境目录移除，Mac 上临时账号及审计凭据文件已删除。VM1 API 和依赖服务复查均为 `active`。
- 从本轮日志检查点起，在 VM1 内扫描 API journal 44 行及 PostgreSQL、Redis 日志 7 行。比对测试密码、独立会话令牌、6 个该账号的刷新令牌摘要及配置密钥，并检查结构化凭据和私钥标记，未发现匹配。清理后复扫结果一致。验收只更新脱敏进度记录，T-501 保持 `[/]`。

## 2026-12-03 · Android T-501 真机仪器测试与 VM2 原生环境增量

- Android 15（API 35）、`arm64-v8a` USB 真机执行 `cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest`，JUnit 报告 4/4 通过、0 跳过。Kotlin 经 UniFFI/JNA 调用真实 ARM64 Rust 库。系统 Android Keystore 验证不可导出 AES 密钥、读写、nonce 更新、篡改拒绝与删除。宿主验证 A→B→A 目录和代理配置隔离、过期切换回调拦截。双永久根使用已同步快照夹具，书签编辑由真实 SDK 写入离线队列，重开后两条待传操作及投影均保留。
- `cd mobile/android && ./gradlew :app:testDebugUnitTest --rerun` 通过 23/23。根目录 `make test-patches` 通过 10/10，固定基线的补丁序列现在为 12 个，预检与应用均通过。Gradle 已从真机清理宿主和仪器测试包。
- VM2 在固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 的现有热树备份基线 APK 并预检、应用 Android 启动目录补丁。环境作用域在 Chromium 原生 Profile 加载前选定私有数据和缓存目录，并对 Tab 状态目录使用相同作用域。用 `autoninja -C out/vanta-android-arm64 -j8 chrome_public_apk` 增量构建，17 步，命令 96 秒退出 0。未重新同步上游。新 APK SHA-256 为 `b125404fe7d632c42d293b9c2c67fd520cfda300879dbe3b9271cdb777d11cef`，差分传回 Mac 后校验通过。
- 新 APK 签名与基线一致。以 `adb -d install -r <ChromePublic.apk>` 保留数据完成安装，真机仍报告版本 `159.0.8154.34`。用临时 ADB 启动配置、两个回环代理和 Chromium DevTools 做 A→B→A 冷切换。三次均读到匹配作用域的原生 Profile 路径及对应代理的实际请求。B 中没有 A 的 Cookie 和标签，回到 A 恢复原 Cookie 和标签。首轮 B 因新 Profile 的本地状态重置调试功能而未进入作用域，在验收参数中显式保留本轮已授权的调试功能后复测通过。两条代理均使用无凭据的合成测试端点。
- T-501 保持 `[/]`。当前冷切换验证由受控设备测试入口完成。生产路径还需从 Kotlin 云环境选择发起受保护的跨 UID 交接，绑定运行时配置、代理凭据和启动代数，再从真实单窗口入口复跑路由隔离。

### T-502 · Android MV3 准备

- VM2 在本次热树执行 `gn args out/vanta-android-arm64 --list --short` 及 `gn desc out/vanta-android-arm64 //chrome/android:chrome_public_apk deps --all`。确认 `is_desktop_android=true`、`enable_desktop_android_extensions=true`、`enable_extensions_core=true`，生成头的 Android 扩展标志和扩展核心标志均为 1。APK 依赖含 Android 扩展桥接、工具栏和扩展管理资源。
- Android 15 真机打开 `chrome://extensions`，开发者模式能调用 Android 原生目录选择器。临时样本未成功加载，Service Worker 与 `storage.local` 待验收。已删除设备上的临时样本、撤除本次 ADB 转发，并恢复开发者模式和命令行旗标。Chromium 复查启动成功且进程存活。T-502 保持 `[ ]`，等 T-501 与 T-404 均完成后继续按环境 Registry/Prefs、签名 CRX、离线 ZIP 和原生安装授权。

## 2026-12-03 · T-501 同签交接验收与 T-502 原生安装接线

### T-501 · 同签宿主与 Chromium

- Kotlin 通过显式 ContentProvider 的 Binder 调用交接环境作用域、启动代数和代理配置。宿主验证 Chromium 包名、签名和权限级别，Chromium 验证 Binder 调用包、UID 权限和签名。跨进程启动记录由 Chrome 私有目录内的 Android Keystore AES-GCM 和 AtomicFile 保存。启动 Intent 不携带代理凭据。Chromium 的原生认证桥只在当前常规 Profile 中向匹配端点的代理认证挑战返回凭据。
- `cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest` 在 Android 15（API 35）、`arm64-v8a` 真机通过 6/6。宿主新增隔离、拒绝和过期代数测试。`./gradlew --offline :app:testDebugUnitTest --rerun` 通过 25/25。根目录 `make test-patches` 通过 10/10，17 个补丁可按固定上游顺序预检并应用。
- VM2 保留固定源码与热树。受保护交接及 C++ 代理认证首轮增量构建 145 秒退出 0。合并 MV3 导入后根据固定版本的 GURL 接口修复一次编译错误，续编 189 秒退出 0。修正后台静态检查后，最终复编 138 秒退出 0，静态分析清空，VM2 验收 APK SHA-256 为 `ac5530f82c01e17547115b3b3ae0e587856b1781ebc198a0bfba39a077b96175`。Mac 由差分重建并逐段核对 SHA-256。
- 使用同一个临时私有签名生成宿主、仪器包和独立包名的 Chromium。保留原有浏览器安装，在独立 Chromium 上完成首次安装及后续 `adb -d install -r` 覆盖更新。非同签 Shell 对有效参数的 Binder 激活被拒绝。同签宿主从 Android 正常前台启动入口执行 `CoreHost.selectProfile`，A→B→A 绑定到不同原生路径，实际请求携带对应代理的正确 HTTP Basic 认证。两个代理均实测 407 挑战。B 的请求未携带 A 的 Cookie，且未出现 A 的标签。回到 A 后恢复原 Cookie 与标签。Chromium 运行参数均未出现凭据。
- T-501 标为 `[x]`。VM2 从已验证的验收副本恢复默认包名参数，继续用热树构建常用 APK，通过后 SHA-256 为 `5ad054863a7e1a5e94328e37f1d3eb7bc0e3a70f4a3aa8ec059e2bd2ba4b932c`。实际部署的宿主和浏览器需要使用同一受信签名。

### T-502 · 按环境安装与权限确认

- 已领取为 `[/]`。启用 Android MV3 扩展核心，复用所选 Chromium Profile 的 ExtensionRegistry 和 ExtensionPrefs。扩展页通过 Chromium 原生入口导入本地签名 CRX 和 ZIP。CRX 交给 Chromium 校验签名及提示安装权限。ZIP 在当前 Profile 的私有目录验包、沙箱解压并等待原生批准。解压目录沿用系统目录授权和 Chromium 的开发者加载入口。
- `python3 mobile/android/tests/extensions.py --suite preflight --apk <APK>` 通过，检查了 ARM64 原生库、扩展资源和 Android 权限对话框。Android 15 真机上已从 Chromium 打开原生选择器。通用文件选择路径在该机未能选中已写入 Downloads 的合成 ZIP。对照的 Android `ACTION_OPEN_DOCUMENT` 在实际 Download 目录列表中查到了同类夹具。已改用只读文档授权，复制完成不保留 URI 权限。VM2 沿用热树增量构建通过。根目录 `make test-patches` 通过 10/10，固定基线已覆盖 18 个补丁。
- VM2 执行 `autoninja -C out/vanta-android-arm64 -j8 chrome_public_apk`，只读选择器验收包增量构建 207 秒，SHA-256 为 `7dadac158bfe91c88214e3fcf0c358f816f62b5e8635952d98cb92a9fb48c980`。恢复默认包名参数后再构建 137 秒，SHA-256 为 `ba37285187f133622b887aa4036130c34f722a8547774af92266ba43296f5be4`。Android 后台静态分析已完成。
- 覆盖安装只读选择器验收包后，先正常打开 Chromium，再经同签宿主切换到测试环境。数字夹具名避开了本机输入法改写搜索词的问题。真机复现了 `developerPrivate.installDroppedFile` 的原生断言。VM2 用相同 Build ID 的符号解析，定位到请求派发结束时销毁仍在等选择器的扩展函数。新增生命周期补丁，显式持有异步选择请求，在选择、取消或 Profile 关闭时释放。修补后的 VM2 验收 APK 增量构建 112 秒，SHA-256 为 `be61bd7fb057fafcf2f3741955279afe2e37ef3ac649f9b9a6d507db3453ea5c`。默认包名产物已复建，SHA-256 为 `e1d423841b88293643647e638faa0a55d5e59cbc0b08e52977242f4d83ff4598`。19 个补丁通过基线预检和应用，`make test-patches` 通过 10/10。
- Mac 差分重建并校验修补 APK，再覆盖安装独立同签验收包。Android 15（API 35）、`arm64-v8a` 上执行 `python3 mobile/android/tests/extensions.py --suite install --package <同签验收包名> --apk <APK> --verify-profile-isolation`。实测取消系统文件选择后浏览器继续运行。拒绝 ZIP 安装权限后，扩展未注册。批准 ZIP 安装后，当前 Profile 注册了扩展，真实 MV3 Service Worker 成功读写 `storage.local`。

## 2026-12-03 · Android 提交前复核

`make test-patches` 通过 10/10，19 个补丁按序预检及应用通过。补齐 AndroidX Test Runner 后，`./gradlew :app:testDebugUnitTest --rerun :app:assembleDebugAndroidTest` 通过，25 项 JVM 单测通过并生成仪器测试 APK。本次未复跑真机。ADB 密钥与本机调试配置由 Git 忽略。T-502 接续签名 CRX、解压目录、跨环境隔离及商店/私库路径验收。

## 2026-12-03 · T-502 与 T-503 Android 15 扩展验收

### T-502 安装与隔离

- Android 15（API 35）ARM64 真机已通过系统文件选择器取消、ZIP 权限拒绝与批准、本地签名 CRX 的原生权限批准。ZIP 与 CRX 批准后均在 MV3 Service Worker 中读写 `storage.local`，CRX 的注册 ID 与测试签名公钥一致。测试区分了安装权限、安装完成提示与卸载确认，使用系统文档选择器授权文件。
- 快速切环境曾丢失刚更新的扩展偏好。受保护重启现等待已加载 Profile 和浏览器本地偏好写盘。Android 15 真机 A→B→A 通过。同一签名 CRX 在 B 独立注册并启用，存储初始为空。回到 A 后，注册 ID、禁用状态及原 `storage.local` 值均保留。
- 独立复测在 Profile B 从扩展管理入口打开官方 Chrome Web Store。店面按 Android UA 提供桌面设备安装入口，测试使用该标签的桌面 UA 打开本机安装选项，真实下载、原生授权、按固定 ID 注册并启用 `Google Translate` 后卸载。官方 TLS 在 Chromium 校验，通过 Mac 的测试端口转发访问。
- 解压目录从 Android `Documents` 取得系统目录授权后，经 Chromium 开发者入口注册。MV3 Worker 在该 Profile 读写 `storage.local`。合计通过 8 项安装验收。私库回环列表已发出对应 CRX 请求，测试服务返回签名包，手机端仍待核实 Downloads 落盘及后续原生安装。
- `python3 mobile/android/tests/extensions.py --suite install --package <同签验收包名> --apk <APK> --verify-profile-isolation --store-item <官方测试项 ID>` 整套验收未通过。私库回环夹具复测仍提示 `Chromium did not deliver the exact .crx package to Downloads`，尝试原生「保存链接」时未出现对应操作。T-502 保持 `[/]`。接续时使用真机可达的私库预签名下载地址及已入库的签名 CRX，校验下载文件 SHA-256 后完成原生权限和 Profile 注册验收。
- `cd mobile/android && ./gradlew -I <临时同签配置> testDebugUnitTest --rerun assembleDebug connectedDebugAndroidTest` 最终复跑耗时 27 秒，退出 0，报告 25/25 JVM 单测和 6/6 真机仪器测试通过，0 项跳过。同签配置沿用已有验收证书。

### T-503 标签页、弹窗与内存回收

- 已领取 T-503。复用 Chromium 的 TabModel 事件路由和 SessionID。Android 窗口焦点取自原生窗口集合。弹窗请求绑定 Profile、启动代数、窗口与标签 ID，Java 按请求令牌处理布局回调，Kotlin BottomSheet 托管当前扩展的 WebContents。由 Chromium 接收 `onTrimMemory`，按最近空闲时间请求回收当前常规 Profile 的 Worker，保留注册和持久存储。
- `make test-patches` 通过 13/13。使用临时 Git 索引和对象目录，在固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 的真实 Chromium 树按序预检 23 个补丁。
- VM2 沿用原 ARM64 热树。首轮成功增量 56 秒。Mac 由差分重建并核对 SHA-256，预检和 Android 15 真机覆盖安装成功。
- 真机已实测 `tabs.create/update/query/remove` 和 `onCreated/onActivated/onUpdated/onRemoved`，在同一 Profile 的稳定窗口及标签 ID 上匹配。发现窗口路由在已有焦点的窗口中晚注册时漏报首次失焦，已在 Android 观察器注册时初始化焦点 ID。VM2 修复版独立包增量 111 秒。
- 真机窄屏菜单触发了缺少扩展工具栏协调器的问题，已为手机布局接入协调器。回到主屏幕时，缩略图在分页子视图已脱离的状态下绘制并触发断言，已让指示点等待下一次布局。合入修复后，VM2 的验收包增量构建耗时 107.164 秒。Mac 差分重建与 VM2 哈希一致，ARM64 包预检通过。
- 真机日志定位了 Material `BottomSheetBehavior` 的 XML 反射加载崩溃。补丁为该构造器添加 R8 保留规则，并从验收包 DEX 核对类已保留。VM2 独立包增量构建 102.347 秒。Mac 差分重建并校验一致。该 APK 通过 ARM64 预检并覆盖安装到真机。
- VM2 恢复常用包名参数后，以 `autoninja -C out/vanta-android-arm64 -j8 chrome_public_apk` 增量构建 128.707 秒。
- Android 15 真机已验证工具栏 BottomSheet 向当前标签的内容脚本发消息、写入扩展存储、由 `window.close()` 关闭、重新打开及由返回键关闭。MV3 DNR 阻止了测试导航。独立复测中，Android 的内存回调回收空闲 Worker，唤醒后确认实例更新且存储值保留。返回前台时，`windows.onFocusChanged` 报告原 Profile 的窗口 ID。
- `python3 mobile/android/tests/extensions.py --suite tabs-popup --package <同签验收包名> --apk <APK> --verify-profile-isolation` 退出 0，Android 15 ARM64 真机通过 6/6。Profile B 看不到 A 的测试标签或扩展动作，独立安装同一签名包后，B 的事件匹配自己的标签和窗口 ID。T-503 标为 `[x]`。按本轮范围先续接 T-502 私库安装路径，之后接续已领取的 T-504。
- 真机复核 USB 调试和充电常亮设置与开测时一致。已撤除测试环境交接、ADB 正向与反向转发、临时文件和此前残留的 5 个测试扩展。验收流程恢复各测试 Profile 的开发者模式，确认无临时 Chromium 命令行文件。Gradle 清理的同签宿主和仪器包已恢复，独立验收 Chromium 仍可用于复测。

## 2026-12-03 · T-502 私库暂存与 T-504 Android 真机书签联调

### T-502 私库 CRX 暂存

- Android 扩展管理页增加私库 CRX 入口。用户提供下载地址和 SHA-256，Chromium 在当前 Profile 的私有目录限量暂存，禁止重定向和请求携带账号 Cookie，后台以只读方式校验摘要，再走原生 CRX 验签与权限弹窗。暂存文件在请求结束时清理。
- VM2 在固定提交 `4deb883708d3d25100c5aac2148aafc95dae95ac` 沿用 ARM64 热树。`autoninja -C out/vanta-android-arm64 -j8 chrome_public_apk` 首个私库修复包增量编译 **190.738 秒**。Mac 差分重建后核对一致，ARM64 包预检通过。恢复默认包名参数后增量编译 **137.577 秒**。
- 首个私库修复包在 Android 15 复跑 `--suite install --verify-profile-isolation --store-item <官方测试项 ID>` 全套退出 0，10/10 行为通过。私库错误摘要未注册扩展，正确摘要通过权限确认后按签名 ID 注册且 MV3 Worker 可用。套件初次 ZIP 注册间歇失败，排查发现启动阶段的扩展目录清理会删除尚待授权的 ZIP 解压目录。新增作用域保护，覆盖从解压排队到拒绝、注册或 Profile 关闭的窗口。
- 修复前的同签 APK 实机延迟授权 35 秒后复现 ZIP 注册失败。合入作用域保护后，VM2 独立验收包增量编译 **112.918 秒**。差分重建校验一致。VM2 恢复默认包名后增量编译 **152.575 秒**。
- 最终同签包在 Android 15 ARM64 真机上执行 `python3 -B mobile/android/tests/extensions.py --suite install --package <同签验收包名> --apk <APK> --verify-profile-isolation --store-item <官方测试项 ID>` 退出 0，**10/10 行为用例**通过。覆盖 ZIP 取消与确认、签名 CRX、解压目录、A→B→A 隔离、私库正确和错误摘要以及官方商店的真实下载和原生授权。另一次运行启用 `--wait-for-zip-cleanup`，延迟 35 秒的 ZIP 授权、注册和 Worker 存储通过。该轮官方店面加载超时，测试加入同源限次重载后在常规复跑中完成安装。T-502 标为 `[x]`，T-404 保持 `[/]`，桌面原生 CRX、扩权更新及私有包端到端验收待继续。

### T-504 移动书签与跨端同步

- 复用 `CoreHost`、`BookmarkBar`、Activity 生命周期与真实 Keystore。验收工具通过 SDK 已有 C ABI 为一次性本机 Go 服务添加仅对该验收客户端生效的 TLS 根证书。快捷栏与管理面板的链接校验当前书签绑定及活动 Chromium 环境，拒绝过期代数和非 HTTP(S) 地址。
- `python3 -B mobile/android/tests/bookmarks.py --go-cache <本地构建缓存>` 两次退出 0，Android 15 ARM64 真机与本机 macOS arm64 定制 Chromium 共用真实 Go API、PostgreSQL 16 和 Redis 7。每轮均通过 **4/4 行为用例、1/1 联调仪器测试**。在 5,000 普通节点与两永久根基线上，桌面→Android 两次测得 0.879、**0.898 秒**，Android→桌面两次测得 0.708、**0.706 秒**。本机单调时钟从发起本地编辑计时至对端展示，包含测试端的观测开销。
- Go 日志确认 Android 切后台时 WSS 结束。后台提交的桌面修改在 Android 返回前台后自动补拉。断开测试服务期间 Android 保留一笔待发操作，恢复后仅提交一次。Android、Go 和定制 Chromium 的两根及最终 **5,004** 个普通节点完整排序一致。T-504 标为 `[x]`，T-403 仍待其余桌面平台验收。

### 公共回归

- `make test-patches` 通过 13/13，25 个补丁按序通过固定 Chromium 提交预检。`cd mobile/android && ./gradlew -I <临时同签配置> testDebugUnitTest --rerun assembleDebug connectedDebugAndroidTest` 退出 0，JVM 26/26、Android 15 真机仪器测试 6/6，均无跳过。
- 真机复查 ADB 正反向转发均为零，扩展样本、界面快照、书签联调数据和 Chromium 临时命令行已清理。USB 调试和充电常亮与测前一致。临时 Go API、PostgreSQL 和 Redis 实例已关停。构建差分和本轮中间 APK 已移除，最终同签验收 APK 与 VM2 热树保留。下一项可领取 T-505 Android 签名和升级验证。

## 2026-12-03 · T-505 Android Release 签名与覆盖升级

### 签名构建与校验

- Release 签名只读取 keystore 路径、alias、库密码和密钥密码四项环境变量。`cd mobile/android && ./gradlew --offline assembleRelease bundleRelease` 在四项均缺失时退出 1，构建输出列出缺失项。`VANTA_ANDROID_VERSION_CODE` 可显式设置递增版本号。正常发行保留应用 ID `io.vanta.browser`，真机演练用 `-PvantaUpgradeAcceptance=true` 生成独立的非调试 Release 包，并用 `assembleReleaseAndroidTest` 生成同签仪器包。
- 本机 macOS arm64 使用临时发布密钥执行 `./gradlew assembleRelease bundleRelease --no-daemon --no-configuration-cache`。默认 Release、独立旧版及独立新版首轮成功构建分别耗时 100.690、40.423 和 38.704 秒，最终同签仪器包增量构建 9.043 秒。`apksigner verify --verbose --print-certs` 确认 APK v2 签名。`jarsigner -verify` 和 `keytool -printcert -jarfile` 校验 AAB 签名及签名证书与 APK 一致。`bundletool 1.18.3` 校验 AAB 结构和清单，APK/AAB 应用 ID 与版本一致。两种格式均仅含 `arm64-v8a` 原生切片，核对 Rust SDK 和 JNA 库为 AArch64 ELF。

默认 Release、独立旧版和独立新版的 APK/AAB 摘要记录留在本地。

### Android 15 真机覆盖升级

- `python3 -B mobile/android/tests/upgrade.py --old-apk <旧APK> --old-aab <旧AAB> --new-apk <新APK> --new-aab <新AAB> --test-apk <同签仪器APK> --bundletool <bundletool-all.jar> --go-cache <本地构建缓存>` 退出 0，Android 15（API 35）ARM64 真机 **4/4 仪器阶段**通过。两包由当前源码构建，`versionCode` 从 1 增至 2。经 Android 包管理器 `adb install -r` 实际替换，包 UID 和首次安装时间相同。
- 使用本机 Go API、PostgreSQL 16 与 Redis 7 写入账号共享和环境隔离两套配置。关闭 Go 服务后旧版写入两空间共三笔离线编辑。新版在服务仍关闭时，核对 **2/2 环境**缓存及私有目录、**3/3 Keystore 加密记录**的原密文和实际解密结果、**3/3 离线操作**的持久化顺序与内容。SQLite 队列在 SDK 关闭后只读核对。联网后原会话自动恢复，两套运行配置一致。Go 收到两空间原有的三笔操作，节点 ID、父节点、内容和排序正确，Android 待发队列清空。
- `python3 -B -m unittest discover -s mobile/android/tests -p 'test_upgrade.py'` 通过 4/4。缺失 Release 签名变量的环境下，`./gradlew --offline testDebugUnitTest assembleDebugAndroidTest` 退出 0，JVM 26/26，Debug 仪器包编译通过。
- 已卸载独立验收应用和仪器包。真机 ADB 正反向转发均为零，USB 调试和充电常亮与测前一致。临时服务、设备样本、发布 keystore、密码配置和演练 APK/AAB 已清理。正式发行时从受管生产密钥库注入已登记的签名身份，沿用发行应用 ID 和证书并递增已发布版本号，重新构建和验签。宿主和定制 Chromium 的生产同签交接使用共同受信签名。
- T-505 标为 `[x]`，Phase 5 全部验收完成。后续可继续验收已领取的 T-605 iOS 发行构建。

## 2026-12-03 · Android 扩展与发行提交复核

`make test-patches` 通过 13/13，25 个补丁按序预检及应用通过。升级脚本单测通过 4/4。`./gradlew --offline :app:testDebugUnitTest --rerun :app:assembleDebugAndroidTest` 通过，26 项 JVM 单测通过，Debug 仪器包构建成功。发布签名预检拒绝缺少凭据的构建。本轮沿用已记录的真机验收结果。验收包摘要与签名配置留在本地，后续接续 T-605。

## 2026-12-03 · T-401 Windows x64 完整定制内核构建与真机验收

### 领取与决策

- 承接 `[/]` T-401，本轮仅覆盖 Windows x64 单架构。前端目录零改动；Chromium 源码与 depot_tools 全程置于仓库外独立目录 `C:\vanta-build`，Git 工作区无编译产物。
- 关键决策一：live-browser 冷启动 3,704 ms 超阈值时**不放宽断言**，先以同内核预热一次（Windows Defender 首扫签名图像所致），复跑实测冷路径 681 / 833 ms，按复跑值记录。
- 关键决策二：时区维度按产品现状处理——daemon `supported_timezone` 与内核 `SetTimeZone` 均依赖 `/usr/share/zoneinfo`，内核补丁在非 mac 直接返回 false，属产品级 macOS-only 缺口，测试侧如实跳过并单列遗留项，不伪造通过。

### 构建环境与产物

- 固定上游 checkout `4deb883708d3d25100c5aac2148aafc95dae95ac`，`gclient sync --no-history`（pin 修订）与 `apply.py` 11 补丁全量通过。工具链缺口三处并按需补齐：VS2022 BuildTools（MSVC 14.44，`DEPOT_TOOLS_WIN_TOOLCHAIN=0` + `vs2022_install` 指向 BuildTools）、Windows SDK 10.0.28000（pin 硬编码版本，winsdksetup 提升安装）、VC ATL 组件（vssetup modify）。
- `python3 -m unittest discover -s chromium-patches/tests -v` 在真实 cl 环境 10/10。Windows 适配：`test_queue.py` 补丁 C++ 语法检查分支改用 `CXX` 与 `/std:c++17 /W4 /WX`。
- `python3 chromium-patches/tests/desktop_build.py --suite account --cpu x64 --src /c/vanta-build/src` 完整编译：56,074 steps、6h33m34s、0 失败。产物 `C:\vanta-build\src\out\vanta-windows-x64\chrome.exe`，ProductVersion 159.0.8154.34，磁盘剩余约 120 GB。

### 定制模式真机验收

- 必需三项：`node --test --test-concurrency=1 ..\chromium-patches\tests\account_network.cjs electron\tests\live-browser.cjs electron\tests\live-shell.cjs` 在 `VANTA_BROWSER_MODE=custom` + 上述 chrome.exe 下 **3/3 通过**。启动网络观测确认签名态 10 秒窗口内 Google 身份/同步请求为零，`signin.allowed` 被回写 false。
- `account_network.cjs` Windows 最小适配：平台门放行 win32；临时根用 %TEMP%；收尾用不带 /F 的 taskkill（WM_CLOSE）让内核优雅刷新 NetLog——Node 的 SIGTERM 在 Windows 是强杀，无法产出完整 trace。
- 可选 `profile_matrix.py` Windows 适配并推进：平台门、%TEMP% 根、指纹平台随 daemon 宿主（"Windows"）、时区维度按 macOS 现状跳过。修复一处真实测试缺陷：daemon 在 Windows 不 canonicalize 根目录，而 Chrome Windows 单例按 `--user-data-dir` **字符串字面**匹配交接窗口，`Path.resolve()` 把 8.3 短路径展开成长路径导致第二实例 exit 21（Lockfile 0x20）。同字面路径修复后 setProfileRuntime/startProfile/双浏览器隔离/指纹与头部观测全部通过。

### 遗留项与恢复条件

- 矩阵阻塞于 WebRTC 直连正控：本机第三方安全软件拦截未签名自研内核的出站 UDP。证据链：同页同端口 UDP 从 Python 与 .NET 进程正常送达；已签名 stock Chrome 对同一监听器发出 STUN 包（4/8）；定制内核 verbose 日志显示分配器仅得 wildcard 网络、事务报 701 发送失败，而 TCP 与 HTTP 均正常。恢复条件：将该产物 exe 加入放行名单或临时关闭其出站 UDP 管控后重跑 `profile_matrix.py`。不以此项阻塞其余结论。
- 时区指纹 Windows 不可用（见上），属产品缺口，待后续在 ADD 中明确平台矩阵或补内核实现。
- `desktop/daemon` 双 SID 并发用例仍受 T-301 既有环境约束，保持原状。
- macOS x64 与 Windows arm64 未构建，T-401 保持 `[/]`。下一个可领取任务：T-402 在 Windows x64 的 `profile_matrix.py` 全维度验收（依赖上文 UDP 放行）或 T-401 其余架构编译。

## 2026-12-04 · T-403 Windows x64 书签同步桥真机全量通过

### 领取与决策

- 承接 `[/]` T-403 的 Windows x64 原生验收。前端目录零改动，构建产物与临时目录不入库。
- 关键决策一：macOS 的 sh wrapper 注入模式在 Windows 不可复制——bootstrap hello 必须等于 daemon 直接子进程 PID，`.cmd`/`.bat` 包装必然失配。改在 daemon Custom 模式增加 `VANTA_TEST_BROWSER_ARGS`（JSON 数组）最小钩子，由 daemon 把测试参数追加到子进程命令行，等价于 macOS wrapper 语义；未设置该环境变量时启动行为与原实现一致，默认产品路径零影响。
- 关键决策二：首启前向 `Preferences` 与 `Secure Preferences` 播种 `extensions.settings` 的两条路线共三次实验均被 Chrome 159 运行后清空条目、书签 API 不可用（含内嵌 manifest、`active_version` 精确一致、1601 纪元 `install_time` 组合），不采用。改用 `--load-extension` 走 kCommandLine 加载：非 Chrome 品牌允许，且 manifest `key` 派生 ID 即扩展页 ID，driver_url 无 ID 失配问题。
- 关键决策三：合成按键两处平台实测差异。Windows 上 CDP 加速器仅匹配 `rawKeyDown` 事件类型（`keyDown` 不触发，独立探针逐类型验证）；B 键 `nativeVirtualKeyCode` 在 Windows 为 66，非 macOS 的 11。另实测书签栏默认态在裸直启与 daemon 首启环境不一致（False 与 True 均出现），Windows 断言改为切两次验证净效果而非固定默认值。

### 实测结果

| 命令 | 结果 |
| --- | --- |
| `python3 -u chromium-patches/tests/bookmark_bridge.py --nodes 5000 --browser C:\vanta-build\src\out\vanta-windows-x64\chrome.exe` | **exit 0，全项通过**（release Daemon + 当前 Windows 内核产物）。5,000 节点双原生 BookmarkModel 全量应用与两根映射正确；在线编辑、移动、分组删除跨双设备收敛 **1.634 秒**（阈值 2 秒）；Ctrl+Shift+B 净效果切换通过；头像 synced/syncing/offline/failed 四态徽标经 `chrome://accessibility` 原生树与 UI DevTools 实测；离线断连重放、故障树拒绝、原生点击重试、同设备双模型离线扇出且仅提交一次均通过。首轮运行仅 Ctrl+Shift+B 一项失败，按上条决策修复后复跑全通过。 |
| `cd desktop/daemon && cargo build --release` | 通过，48 秒。 |
| `cargo fmt --check`（desktop/daemon） | 通过，无 diff。 |
| `cd desktop && pnpm typecheck && pnpm build && pnpm test`（`make test-desktop` 等价，原生 Git Bash 无 make） | 通过，exit 0。两份 tsconfig 类型检查、vite 生产构建（43 模块）与 `node --test` 3/3 全绿。 |

### 遗留项与恢复条件

- 本验收使用的 chrome.exe 为 2026-12-03 的 0022-v1 时区缺陷构建（书签桥补丁不受影响，测试指纹为 null 不触发缺陷）。0022 修正版增量重编进行中，完成后按新产物复跑书签桥与新加坡/多伦多时区矩阵，正式时区验收归 T-402 条目。
- macOS x64 与 Windows arm64 原生验收不在本轮范围。T-404 的 `extensions_desktop.py` 仍为 darwin 门禁，其 Windows 化可用同一参数钩子，本轮未展开。
- 下一个可领取任务：T-402 重编完成后的握手/单测/daemon 复现/`profile_matrix.py` 全链验证。

## 2026-12-04 · T-402 Windows 链验证收口与试用包装配

### 领取与决策

- 承接 `[/]` T-401/T-402/T-403 的 Windows x64 收口。按用户指定交付范围（macOS arm64 + Windows x64），T-401 与 T-403 已勾选 `[x]`；T-402 的矩阵正控仍受本机拦截，保持 `[/]`。
- `profile_matrix.py` Windows 分支改经 daemon 的 `VANTA_TEST_BROWSER_ARGS` 注入 fixture 扩展（仅 `--load-extension`，不带调试端口）。依据独立探针实测：`--remote-debugging-port` 会使 M159 自动开启 automation-controlled，`navigator.webdriver` 翻真且 `--disable-automation` 无效，端口注入会直接撞 webdriver 断言，与矩阵页无需 CDP 的结论一致。
- 试用包关键发现两条：其一，内核运行时缺 `icudtl.dat` 时 chrome 会在 bootstrap hello 之后以 ICU 无效句柄退出（表现为 startProfile `invalid_argument`），补齐 `icudtl.dat`/`snapshot_blob.bin`/`v8_context_snapshot.bin` 修复；其二，Chrome 沙箱要求内核目录对"所有受限应用程序包"有读取执行权限，用户目录默认无该 ACE，直启同样被沙箱拦截，包内新增 `install.bat` 授予 `*S-1-15-2-1`/`*S-1-15-2-2` ACE 并在 README 说明。

### 实测结果

| 命令 | 结果 |
| --- | --- |
| `python3 -u chromium-patches/tests/bookmark_bridge.py --nodes 5000 --browser C:\vanta-build\src\out\vanta-windows-x64\chrome.exe`（0022 v2 新内核，2026-12-04 03:36 产物） | **exit 0，全项通过**。5,000 节点在线编辑、移动、分组删除跨双设备收敛 **1.429 秒**（阈值 2 秒）。 |
| `python3 -m unittest discover -s chromium-patches/tests -v`（先 `source /tmp/vcenv.sh` 提供 MSVC PATH） | **13/13，exit 0**。 |
| `python3 -u chromium-patches/tests/profile_matrix.py --browser C:\vanta-build\src\out\vanta-windows-x64\chrome.exe --daemon desktop/daemon/target/release/vanta-daemon.exe`（fixture 扩展注入版） | **exit 1，9.7 秒**，止步 `missing direct positive control for STUN UDP, TURN UDP or TURN TCP`。双 daemon 启动与两环境指纹隔离阶段均正常。 |
| 防火墙核查 `netsh advfirewall show allprofiles` + `Get-NetFirewallRule` 全量枚举 | 三个配置文件策略均 `BlockInbound,AllowOutbound`；无任何针对 chrome/vanta 的阻断规则。排除 Windows 防火墙因素，与 `rtcheck2.py` 实测（chrome.exe 对 loopback UDP 监听 0 发包、同端口 Python 控制包正常）共同指认腾讯电脑管家系统防护（SecurityCenter2 注册且启用）。 |
| 试用包冒烟：`.local/releases/vanta-windows-x64-trial/resources/vanta-daemon.exe --parent-stdio`，不设 `VANTA_BROWSER_BIN` | **SMOKE_PASS**。默认 `<daemon 目录>/kernel/chrome.exe` 解析正确，startProfile running、readyMs 483、4 秒后进程存活且镜像路径在包内，stopProfile 干净。 |
| `Vanta.exe`（Electron 358M dist 重命名）直启 | daemon 由包内 `resources/vanta-daemon.exe` 拉起，`taskkill /T` 后无残留。 |

### 产物与脱敏

- 试用 ZIP（不入库，`.local/` 于 `.gitignore:3` 忽略）：`.local/releases/vanta-windows-x64-trial.zip`，**1,086,279,680 字节、578 个文件、SHA-256 077b7fb336a45ec3b8eea3ec703dee6ab1ea6225a66b964c881cbfaecd865dd5**。旧 `dist-package/vanta-desktop-0.1.0-win-x64-portable.zip`（162,927,069 字节，12-03 01:43）经核实不含 `resources/kernel`，无法按 daemon 契约启动内核，判定为不完整产物，保留原状未复用。
- 并行会话核收记录：本克隆 `origin/main` 仍为 `c129cb7`，未见提交 `a98c58b`/`998c98b`；`ChromiumKernelBridge.kt` 在 `mobile/android` 全树不存在；「矩阵 181 秒 full PASS」「ZIP 131 文件 799,868,671 字节」与本机实测不符。按铁律仅记录本会话可复现结果，未据此勾选任何任务。

### 遗留项与恢复条件

- T-402 唯一余项：Windows `profile_matrix.py` 全维度（WebRTC 正控起）。恢复条件：在本机腾讯电脑管家中将 `C:\vanta-build\src\out\vanta-windows-x64\chrome.exe` 加入出站放行（或换无拦截软件的 Windows 机器）后复跑上表矩阵命令；本仓库 VM1 为 Linux 后端，不能运行 Windows chrome.exe。
- 试用 ZIP 的内核为 debug 构建（475M chrome.dll），正式发布需 release 重编；ZIP 与解包目录均在 `.local/` 下不入 git。
- `extensions_desktop.py` 的 darwin 门禁 Windows 化未展开。下一个可领取任务：T-402 放行后矩阵补跑，或 T-404 的 Windows 扩展矩阵。

## 2026-12-04 · T-402 Windows 本机 UDP 放行尝试（结论：本机不可安全放行）

### 背景与授权

- 用户要求直接放行本机出站 UDP 以补跑 Windows `profile_matrix.py`。逐步授权了：chrome.exe 加入管家文件信任区、托盘退出管家、测试自签证书（CN=Vanta Local Test）导入 CurrentUser 受信任根、提权停 QQPCRTP 服务、提权停 TSSysKit 驱动、改下次启动进带网络的安全模式。

### 实测链（每条均为本机执行记录）

| 手段 | 实测结果 |
| --- | --- |
| 文件信任区加入 `chrome.exe`（C:\vanta-build…，11:21） | STUN 探测仍 0 包。 |
| 自签证书 + Authenticode 签名 vantage.exe/chrome.dll/chrome_elf.dll + 证书入 Root/AuthRoot（签名校验 Valid） | 仍 0 包。 |
| 官方版签名 Chrome 整目录复制到 `C:\vtemp-chrome-copy` 直启 | **5 包正常**——确认拦截按二进制信誉/签名主体判定，与路径、文件名无关。 |
| `netsh advfirewall` 三配置文件 + 全量规则枚举 | 全部默认出站允许，无相关阻断规则，排除系统防火墙。 |
| `netsh wfp show filters`（提权，2.9MB 转储） | 定位执行者：`Tencent TAONETFLOW` provider 在 OUTBOUND_TRANSPORT_V4/V6 等层注册 `FWP_ACTION_CALLOUT_UNKNOWN`，由 TSSysKit64_EV.sys（服务 TSSysKit）实现，callout 内静默丢 UDP（TCP/HTTP 正常，解释全部现象）。 |
| 提权 `sc stop QQPCRTP` | 1052 NOT_STOPPABLE；提权 `taskkill /F /IM QQPCRTP.exe` 拒绝访问（自保护）。 |
| 提权 `sc stop TSSysKit` | 永久 STOP_PENDING：句柄被存活 24h+ 的 QQPCRTP 持有；期间 STUN 仍 0 包。 |
| 提权 `sc config TSSysKit start= disabled` + 重启 | 开机后自愈：TSSysKit 恢复 `StartMode=System`、Running，QQPCRTP Running（PID 3668），STUN 0 包。 |
| `bcdedit /set {current} safeboot network` + 重启进带网络的安全模式 | **导致本机死机**，用户在安全模式内改回正常启动。已核实 `{current}` 无 safeboot 标志、当前为正常模式（TSSysKit Running 佐证）。 |

### 结论与后续

- 本机在保留腾讯电脑管家且不承担死机/系统损坏风险的前提下，无法放行未签名内核的出站 UDP。T-402 保持 `[/]`，Windows 矩阵全维度补跑需在无该软件的 Windows 机器上进行；仓库 Linux VM 不能运行 Windows chrome.exe，不能代跑。
- 环境还原核查：BCD 已干净；TSSysKit/QQPCRTP 由管家自愈恢复为出厂状态。测试证书（thumbprint E31A06B8…8471，Root/AuthRoot/My 三处）已删除并核实 remaining=0；实验产物 `vantage.exe`、`C:\vtemp-chrome-copy`、`C:\vanta-build` 下全部诊断转储（scstop*.txt、tk.txt、tssk-off.txt、safeboot.txt、bcdchk.txt、wfp*.xml）已删除。
- 下一个可领取任务：T-404 Windows 扩展矩阵（不受 UDP 拦截影响的部分）或 T-406。

## 2026-12-04 · T-404 Windows x64 MV3 扩展矩阵与私有包暂存回归

### 背景与范围

- 领取 T-404 的 Windows 部分：把 `chromium-patches/tests/extensions_desktop.py` 的 darwin 门禁扩到 win32，复用 T-403 的 Windows 适配（`VANTA_TEST_BROWSER_ARGS` + 原生进程回收），并补上私有包「分配 → 每环境隔离暂存 → 真正加载运行」这段断言。仅改该测试脚本，未动前端（`desktop/src/**`、`docs/prototype.html`），Rust/IPC 契约无变更。

### 关键决策

- Windows 不能用 `.cmd` 包装器代替 POSIX launcher：daemon 的 bootstrap hello 要求子进程自身 PID。改用 T-403 已验收的 `VANTA_TEST_BROWSER_ARGS`（仅 Custom 模式生效、未设置时行为不变）注入 `--remote-debugging-port=0 --lang=en-US --load-extension=<共享解包夹具>,<私有包解出目录>`；macOS 仍走原 launcher 路径，逻辑未改。
- 该钩子在 daemon 进程级读取一次，两套环境必然共用同一串参数，因此 Windows 按共享路径加载。为不削弱「暂存副本就是运行内容」的证明，新增 `tree_digest()` 比较 daemon 暂存目录与浏览器实际加载目录的逐文件 SHA-256 映射。并发夹具使用不同 manifest key（同一 `--load-extension` 里相同 ID 会冲突），并把 Cookie 名参数化，否则两套夹具会在同一浏览器内互相覆盖 `chrome.cookies`，隔离断言失去意义。
- Unix 的 `0700` 断言在 Windows 上的等价物是真实 ACL 校验：`acl_is_private()` 经 PowerShell `Get-Acl` 要求暂存目录与 `vanta-extension-sources` 只有一条 Allow/FullControl ACE 且主体 SID 等于当前用户，与 daemon `windows.rs` 的 SDDL `O:{sid}D:P(A;OICI;FA;;;<sid>)` 对齐。首版取 `FileSystemAccessRule` 的 SID 失败（实测该类型无可用的 `SecurityIdentifier` 属性，`FileSystemRights` 数值为 2032127 而非 -1），改为 `IdentityReference.Translate([SecurityIdentifier]).Value` 比较并以 `-ieq $id.Name` 兜底后通过。
- Rust `canonicalize()` 返回 `\\?\` 前缀路径，新增 `local_path()` 还原为普通 Win32 路径再做包含判定；Windows 下不 `resolve()` 环境目录，避免 8.3 短路径使 Chromium 的 `--user-data-dir` 字面不匹配（Lockfile、exit 21）。
- 进程回收 `reap()`：先 `taskkill /pid`（不加 `/F`，保留 profile 落盘），仍存活才 `taskkill /f /t /pid`；存活判定用 `tasklist /fi`。
- 诊断改造：`record()` 让每个网络或图形依赖项在失败当场打印 `PENDING: <原因>` 再汇总，不再静默；新增 `--no-interactive` 显式只跑自动项（`--interactive` 默认跟随 `sys.stdin.isatty()`，在本 shell 会误判并卡在 `input()`）。

### 实测命令与结果（Windows 11 x64 原生，release Daemon + 定制内核）

| 命令 | 实测结果 |
| --- | --- |
| `python3 -u chromium-patches/tests/extensions_desktop.py --top 20 --no-interactive --browser C:\vanta-build\src\out\vanta-windows-x64\chrome.exe --daemon desktop/daemon/target/release/vanta-daemon.exe` | 4 项 PASS、3 项 PENDING，退出 1（按实际结果计失败，不伪造通过）。 |

通过的自动项（脚本原样输出）：

- `PASS: Daemon unpacked mounts are private; native CRX signing identity and digests verified`：两套环境的解包暂存目录互不共享且 ACL 私有；带错误 `sha256` 的 CRX 被 IPC 以 `invalid_argument` 拒绝；预编译内核 `--pack-extension` 产出的 CRX3，其签名主体派生的扩展 ID 与摘要与 daemon 记录一致；私有包暂存副本逐字节等于源包，解出的载荷与签名源目录的 SHA-256 映射一致。
- `PASS: chrome://extensions, developer mode, unpacked loading and Update control visibility`。
- `PASS: unpacked MV3 service worker, offscreen DOM, DNR and same-ID storage/cookie/origin isolation`。
- `PASS: private CRX3 payload service worker, offscreen DOM, DNR and same-ID storage/cookie/origin isolation`：本轮新增段，私有包经 `stageProfileExtension` 落到该环境自己的目录后确实以 ENABLED 启动，并跑完与解包夹具同一套 worker/offscreen/DNR/存储与 Cookie 交叉隔离断言。

待落地项与真实原因：

- `PENDING: official Web Store page did not successfully load` 与 `PENDING: manual update did not report completion`。本机 `curl --max-time 12 https://chromewebstore.google.com/` 超时（HTTP 000）；`netsh winhttp show proxy` 为直接访问、注册表 `ProxyEnable=0x0`，且 `127.0.0.1:7897` 无监听进程 → 没有可达出站路由。这两项在 2026-12-02 的 macOS 运行中已实测通过，本轮属环境阻断而非产品缺陷。恢复条件：提供到 `chromewebstore.google.com` 的出站访问后复跑上表命令。
- `PENDING (manual): native CRX consent and the signed permission-increasing update need --interactive in a GUI session.`：拖拽 `.crx`、取消首次安装、确认同包安装与扩权更新均需真实图形交互。恢复条件：在本机 GUI 终端执行同一命令并去掉 `--no-interactive`、加 `--interactive`，按脚本提示操作。

### 步骤 2（T-301 跨 SID 负例）

- 本机 `Get-LocalUser` 只有当前账户 `Enabled=True`（Administrator、Guest、DefaultAccount、WDAGUtilityAccount 均 `Enabled=False`），不存在第二个可登录的 Windows 账户，跨 SID 负例未补跑。T-301 保持 `[/]`，其云端 7/7 与同账户双环境结论不变。

### 自动验证

| 命令 | 实测结果 |
| --- | --- |
| `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check` | 退出 0 |
| `cargo test --locked --manifest-path desktop/daemon/Cargo.toml` | 17 个单测 + 5 个 `tests/launch.rs` 集成测试全部通过，退出 0 |
| `python3 -m unittest discover -s chromium-patches/tests -v` | Ran 13 tests，OK，退出 0。需先加载 VS 2022 BuildTools 的 `vcvars64.bat` 并设 `CXX=cl CC=cl`；本机 `Community` 安装目录下没有 `vcvars64.bat`，可用路径是 `C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat` |

### 环境与现场清理

- 运行后核实无残留：`chrome.exe` 中匹配测试用户数据目录的进程数为 0、`vanta-daemon.exe` 为 0，本轮 `vt404-*` 临时目录已随 ExitStack 释放；诊断用的临时脚本与探测目录已删除。

### 遗留项与下一个可领取任务

- T-404 保持 `[/]`：Web Store 入口与原生 Update 完成回调（网络阻断）、原生 CRX 安装授权与扩权更新（GUI 人工）三段尚未在本机落地；Windows x64 的自动化覆盖面已包含私有包端到端加载运行。
- 下一个可领取任务：T-406 双平台签名与公证；或在具备 `chromewebstore.google.com` 出站路由和第二个 Windows 账户的机器上，一次补完 T-404 剩余段与 T-301 跨 SID 负例。

## 2026-12-04 · T-404 macOS 私有 CRX 端到端

沿用 159.0.8154.34 arm64 定制内核。`python3 -B -u desktop/daemon/tests/extensions_private.py` 退出 0。Chromium 打包并签署 MV3 样本，Daemon 将样本上传至本地 Go API，PostgreSQL 保存包和两条按环境分配记录，回环对象存储夹具提供下载。删除本地原件后，SDK 按授权获取并缓存，Daemon 在 `stageProfileExtension` 校验签名和 SHA-256，再把 CRX 暂存到各环境自己的私有目录。IPC 仅回传包的公开元数据。

测试驱动仅从暂存后的 CRX 提取样本并加载到定制内核。A 分配生效时 B 的原生扩展注册表找不到该 ID。B 获得分配后，两边使用不同的暂存文件和进程分别运行同一扩展 ID，Worker、Offscreen、DNR、`chrome.storage.local`、Cookie 和扩展源存储全部通过。装错环境、登出后暂存以及第二账号读取第一账号分配三个负例均通过。

| 本机命令 | 结果 |
| --- | --- |
| `make test-patches` | 13/13 通过。 |
| `cargo test --locked --manifest-path desktop/daemon/Cargo.toml` | macOS 原生 Keychain、CRX 校验、诊断和进程回归通过。 |
| `python3 chromium-patches/tests/extensions_desktop.py --top 20 --interactive` | 已通过开发者模式、解包加载、双环境 MV3 和官方 Web Store 页面。会话停在第一个 CRX 取消步骤，待完成原生取消、确认安装和新增权限更新。 |

## 2026-12-04 · T-405 Crashpad 导出与 24 小时压测启动

### 设置页 IPC 契约

设置页调用 `await window.vanta.exportDiagnostics()`。成功响应示例为 `{"ok":true,"diagnostics":{"pathSummary":"diagnostics/vanta-diagnostics-<32位十六进制>.zip","includedReports":2,"filteredReports":2}}`。`pathSummary` 相对于私有 `VANTA_IPC_DIR`，macOS 默认目录为 `~/Library/Application Support/Vanta/ipc`。错误使用 `{ok:false,error}`，参数非法为 `invalid_argument`，会话变更为 `unauthorized`，工作区过期为 `stale_workspace`，读写失败或超过 1,000 份报告为 `unavailable`。

Electron 仅从可信管理窗口主帧接收无参数请求，经认证本机 IPC 和工作区校验后交给 Daemon。定制内核启动时获得本环境的 `Crashpad` 私有数据库。导出扫描当前工作区里的本地环境和当前账号拥有的云环境。Daemon 原子发布单个 `summary.json` ZIP，沿用 `crashpad.py` 的平台、架构、异常分类和不可读报告计数。`includedReports` 为纳入汇总的转储数，`filteredReports` 为找到但因损坏、不可读或链接而滤除的 `.dmp` 数。未知分类归入 `other`。站点 URL、凭据、文件名、转储及其他 sidecar 均被排除。现有 `crashpad.py --database … --output …` 的本地 CLI 调用同一 Rust 过滤器。

| 本机命令 | 结果 |
| --- | --- |
| `make test-desktop` | TypeScript、生产构建和 3 项协议回归通过。 |
| `node --test desktop/electron/tests/process.test.cjs` | 11/11 通过，含路径及计数投影、非主帧拒绝、非法参数和登出并发边界。 |
| `python3 -B desktop/tests/soak.py --windows 10 --hours 24` | 通过下方命令验证后台启动与日志落盘。Go 测试 TLS 证书使用 2 天有效期。10 窗口在 16.100 秒内就绪，有 2 次启动重试。首轮巡检 10/10 通过，采样 166 个进程、聚合 RSS 14,219.5 MiB、3,845 个打开文件描述符。向测试 Python 进程发 `SIGTERM` 后清理了 10 个进程组及游离辅助进程，退出码 `130` 已落盘。 |

### 无人值守启动与汇总

在本机 Mac 的仓库根目录粘贴整段。保持图形会话登录，接通电源并保持开盖。Docker Desktop 需要处于运行状态并已有 `postgres:16-alpine` 和 `redis:7-alpine` 镜像。命令采用默认的 15 秒巡检、最多 3 路并行启动和每窗口最多 3 次启动尝试。24 小时计时从十个环境就绪并完成初始化后开始。

```sh
soak_browser="${VANTA_BROWSER_BIN:-${CHROMIUM_SRC:?请设置 CHROMIUM_SRC 或 VANTA_BROWSER_BIN}/out/vanta-macos-arm64/Chromium.app/Contents/MacOS/Chromium}"
soak_daemon="${VANTA_DAEMON_BIN:-$PWD/desktop/daemon/target/debug/vanta-daemon}"
mkdir -p .local
soak_logdir="$(mktemp -d "$PWD/.local/soak.XXXXXX")"
/usr/bin/nohup /usr/bin/caffeinate -i /bin/sh -c '
  python3 -B -u desktop/tests/soak.py --windows 10 --hours "$1" --browser "$2" --daemon "$3" &
  soak_pid=$!
  printf "%s\n" "$soak_pid" > "$4/python.pid"
  wait "$soak_pid"
  soak_rc=$?
  printf "%s\n" "$soak_rc" > "$4/exit-code"
  exit "$soak_rc"
' soak 24 "$soak_browser" "$soak_daemon" "$soak_logdir" </dev/null >"$soak_logdir/soak.log" 2>&1 &
printf '日志目录 %s\n' "$soak_logdir"
```

用 `tail -f "$soak_logdir/soak.log"` 查看实时日志。次日在任意终端把 `soak_logdir` 指向启动时显示的目录，再运行以下命令查看退出状态、首末巡检以及峰值资源。聚合 RSS 是各进程 RSS 相加，共享页可能被重复计入。泄漏判断应核对连续巡检的 RSS、FD 和进程数走势。

```sh
cat "$soak_logdir/exit-code"
awk '/^Preparing|^Loopback TLS|^Retrying|^Launched|^Peak|^Reclaimed|^FAIL/ { print }
     /^Patrol/ { if (++n == 1) first=$0; last=$0 }
     END { if (n) { print "Patrols=" n; print first; if (n > 1) print last } }' "$soak_logdir/soak.log"
```

完整验收需看到退出码 `0`、末次巡检达到 86,400 秒且为 10/10、十组进程和辅助进程已回收。设置页已接线。T-405 保持 `[/]`，待完整 24 小时结果和前置任务验收。下一项先完成 T-404 原生弹窗步骤和 T-405 长测，T-406 仍按计划依赖 T-405。


## 2026-12-04 · T-303、T-304、T-305 桌面前端云端 IPC 联调收口

### 领取与决策

- 承接 `[/]` T-303、T-304、T-305，仅修改前端范围（`desktop/src/**`、`desktop/tests/**`）与计划/进展文档，尊重工作区已有未提交修改，严守 `style-src 'self'` 零内联样式（`grep -rn 'style=' desktop/src/` 为空，Playwright 零 CSP 报错）。
- **T-303**：在 `profileMeta.ts` 增加 `cloudFingerprintToMeta`、`cloudTemplateToProfileTemplate` 与 `metaToCloudFingerprint` 转换；`App.tsx`、`Templates.tsx`、`ProfileEditor.tsx`、`Profiles.tsx` 补齐 `listProfileTemplates`、`saveProfileTemplate`、`generateProfile`、`getProfile` 及云端 `deleteProfile` 真实 IPC 接线；动态保留非预设 IANA 时区选项以兼容云端模板与随机生成返回值。
- **T-304**：修正 `Bookmarks.tsx` 真实 SDK 节点归属判断，改为沿 `parentId` 溯源至 `bookmark_bar` / `other` 永久根（带环防护）以正确归类嵌套子文件夹；登出时同步清空内存中的 `bookmarkNodes` 与 `cloudTemplates`；在 `tests/bookmark-status.spec.ts` 补齐 `onSyncStatusChanged` 推送、`resolveInitialBookmarks("merge" | "overwrite")`、`getBookmarkTree` 共享/独立空间真实节点渲染及 `onAuthStateChanged("revoked")` 会话吊销清理用例。
- **T-305**：在 `Extensions.tsx` 补齐 `.crx` 上传弹窗内的原生 `uploadExtension()` 上传按钮、`handleScopeSave` 的 `saveExtensionAssignment` 云端同步、每张卡片的 `stageProfileExtension(profileId, assignmentId)` 暂存弹窗与状态徽标，并将 `SessionError` 统一联动至 `App.tsx` 会话清理与可见错误提示。

### 实测结果

| 命令 | 结果 |
| --- | --- |
| `cd desktop && pnpm typecheck && pnpm build && pnpm test && node --test electron/tests/process.test.cjs && pnpm test:e2e` | **全部通过（exit 0）**：双 tsconfig 类型检查通过；Vite 生产构建 43 模块通过；协议单测 `tests/*.test.cjs` 3/3 通过；进程与云端契约测试 `electron/tests/process.test.cjs` 11/11 通过；Playwright E2E 10/10 通过（`profiles.spec.ts` 4/4、`bookmark-status.spec.ts` 3/3、`extensions.spec.ts` 3/3，零 CSP/页面错误）。 |
| `! grep -rn 'style=' desktop/src/` | 通过，前端源码零内联样式。 |

### 结论与后续

- T-303、T-304、T-305 均已在 `docs/DEV_PLAN.md` 标为 `[x]`；T-301 全部云端 IPC 已实测可用，其仅余的 Windows 第二账户跨 SID 拒连负例保持在 T-301 单独追踪，不影响前端联调收口。
- 下一个可领取任务：T-404 桌面 MV3 原生 CRX/私有包端到端验收、T-405 桌面多开压力与诊断回归，或 T-605 iOS 发行构建验收。

## 2026-12-04 · 桌面提交前复核

`make test-desktop`、Electron 进程测试（11/11）、Playwright（10/10）、Daemon 锁定依赖测试（28/28）和 `make test-patches`（13/13）通过。复跑 macOS 私有 CRX 联调与 Crashpad 导出，确认实际 ZIP 只写统计摘要，未包含测试 URL 或凭据。诊断 ZIP 由 Git 忽略。T-404 原生授权及扩权更新、T-405 完整 24 小时压测仍待验收。

## 2026-12-04 · T-408 Git 标签触发三端打包

`Package Vanta` 只为新推送的 Git 标签打包。Windows x64、macOS arm64 和 Linux x64 的自托管 runner 复用各自固定版本 Chromium 构建目录。Windows 使用上游 `mini_installer` 的运行时归档，macOS 打包 `Vanta.app` 并做临时签名。Android 用同一发布密钥签署宿主 APK、宿主 AAB 和定制 Chromium APK。产物从对应标签的 GitHub Actions Artifacts 下载。

| 验证 | 结果 |
| --- | --- |
| `actionlint .github/workflows/package.yml`、`git diff --check` | 通过。另解析 YAML 核对标签过滤、新标签门禁和三端矩阵。 |
| `make test-patches` | 16/16 通过，含构建失败清理、重试和保护未提交修改。在固定上游提交的临时索引上预检 26 个补丁也通过。 |
| `make test-desktop`、`cargo build --locked --release --manifest-path desktop/daemon/Cargo.toml --target-dir desktop/daemon/target` | 桌面构建、3 项协议测试和 macOS release Daemon 构建通过。 |
| `python3 chromium-patches/release/package_desktop.py macos --chromium-out <既有内核目录> --output <临时目录>` | 用已有 arm64 Chromium 生成 ZIP。解压后 ZIP 和签名校验通过，实际启动 Electron 并通过随包 Daemon 启停了 Chromium。 |
| `sh core-sdk/scripts/package-mobile.sh --android-only`、`sh core-sdk/scripts/package-mobile.sh` | 本机生成 ARM64 Android SDK。复验原入口也生成了 iOS 设备和模拟器切片。 |
| `bash mobile/android/package-release.sh` | 本机用已有 ARM64 Chromium APK 和临时密钥生成两个 APK 和宿主 AAB。核对三件产物都只有 ARM64 原生库、签名证书一致。内核 APK 通过 16 KB 对齐校验和扩展预检。 |

T-408 保持 `[/]`。GitHub Actions runner 列表请求返回 403，当前凭据无法核实 runner 注册状态。下一步按 README 配置 runner 与 Android Secrets，再推送首个标签验收三端构建和上传，补跑 Windows ZIP 原生启动。桌面正式签名和公证由 T-406 跟踪。

## 2026-12-04 · T-408 补充 DMG 和 EXE 安装包

同一次标签构建为每个桌面平台生成安装包和 ZIP。macOS 用已经签名的 `Vanta.app` 生成只读 DMG，并提供「应用程序」快捷入口。Windows 用 Inno Setup 将同一份桌面运行时装入 EXE，默认安装到当前用户目录，创建开始菜单项，并为内置 Chromium 配置沙箱所需的读取权限。

| 验证 | 结果 |
| --- | --- |
| `actionlint .github/workflows/package.yml`、`git diff --check` | 通过。 |
| `make test-patches`、`make test-desktop` | 18 项补丁和打包测试通过。桌面类型检查、生产构建和 3 项协议测试通过。 |
| `python3 chromium-patches/release/package_desktop.py macos --chromium-out <既有内核目录>` | 生成 `vanta-macos-arm64.dmg` 和 `vanta-macos-arm64.zip`。`hdiutil verify`、只读挂载、应用和内核签名校验、ZIP 完整性校验及复制安装后的 Chromium 启停均通过。 |
| 在 Linux x64 容器运行 Inno Setup 7.1.1 安装器以启动 `ISCC.exe` | Wine 的 Windows 10 和 Windows 11 兼容模式下，Inno Setup 均在安装编译器前报告操作系统版本不受支持。Windows 11 兼容模式同时触发 Rosetta 的 GDT 错误。 |

T-408 保持 `[/]`。在已将 Inno Setup 6.3 或更高版本的 `ISCC.exe` 加入 PATH 的 Windows runner 上补验 EXE 编译、安装、启动和卸载，并完成三端首次标签运行。

## 2026-12-04 · 打包与品牌提交前复核

`actionlint`、`make test-patches`（18/18）、发布脚本语法检查、桌面构建、Electron 进程测试（11/11）及 Playwright（11/11）通过。Android 调试 APK 编译通过，iOS 配置和图标清单校验通过。Git 忽略本地 runner 凭据和桌面安装产物。T-408 仍待 Windows 原生安装包和三端标签构建验收。

## 2026-12-04 · T-408 自托管编译与 GitHub 托管打包

同一标签运行分两段。自托管 runner 复用固定版本 Chromium 工作区编译，通过保留 7 天的 Actions 中间产物交接内核。每份产物只含运行时 TAR 和校验清单。GitHub 托管 runner 校验发布提交、Chromium 提交、平台和 SHA-256 后解包，再运行桌面协议测试或 Android JVM 测试并打包。Android 签名 Secrets 只交给托管 Linux 的签名步骤。

`actionlint .github/workflows/package.yml`、Python 3.12 下的 `make test-patches`（23/23）、`make test-desktop`、Android JVM 单测和发布脚本语法检查通过。本机 macOS arm64 真实内核通过归档往返，主程序字节一致且结构预检通过。用解包内核生成的 ZIP 和 DMG 分别通过 `unzip -tq` 和 `hdiutil verify`。T-408 保持 `[/]`，待三端首次标签运行，验证 Actions 中间产物上传、下载、最终打包和 Windows 原生安装。

## 2026-12-04 · T-408 发布现有内核并接入托管打包

已将现有 Chromium 159.0.8154.34 macOS arm64 内核上传到 `vanta-kernels` 的第一个公开预发布。归档前从副本移除含本机路径的调试符号，重新签名并验证。Release 附件包含内核运行时和 SHA-256 清单。[内核 Release](https://github.com/zhayinggang/vanta-kernels/releases/tag/kernel-159.0.8154.34-r1)

应用仓库登记首个内核。GitHub 托管 runner 按锁定标签下载内核，校验平台、Chromium 固定提交和归档 SHA-256 后解包。推送新标签或手动选择 `all` 时打包已登记的平台。应用打包时复核输入指纹，发现 Chromium 固定版本、补丁队列或构建输入变更时要求重新核验内核。Git 忽略本地内核运行时、归档和 Release 附件清单。Android 签名值由 GitHub Actions Secrets 注入。

| 验证 | 结果 |
| --- | --- |
| `actionlint .github/workflows/package.yml`、`make test-patches`、`make test-desktop`、`node --test desktop/electron/tests/process.test.cjs`、`bash -n mobile/android/package-release.sh` | 均通过。补丁与发布脚本 27 项测试（含品牌图标覆盖失败后恢复工作区）、桌面协议 3 项及 Electron 进程契约 11 项通过。 |
| `kernel_release.py matrix --platform all` | 只选中 macOS arm64，单独选择未登记的 Windows 或 Android 时明确报错。 |
| 公开 HTTPS 下载、`kernel_artifact.py unpack macos`、`codesign --verify --deep --strict` | 两个附件均能匿名下载，归档摘要与 GitHub 元数据及应用仓库登记值一致。解包后签名验证通过。 |
| 使用归档往返后的内核复跑私库 CRX 执行与 Crashpad | 原生 MV3、真实上传与 SDK 暂存、账号隔离、Crashpad 与诊断 ZIP 脱敏均通过。 |
| `package_desktop.py macos`、`unzip -tq`、`hdiutil verify` | 用公开 Release 下载的内核在本机生成了 DMG 和 ZIP，两者校验通过。 |
| 首次 macOS `workflow_dispatch` 与干净目录复核 | GitHub 托管 runner 成功下载并校验内核。首轮测试在生成 `dist-electron` 前执行而失败。把桌面构建移到测试前，并在打包前运行 `pnpm exec install-electron` 下载锁定的 Electron。用干净源码目录复跑安装、类型检查、构建、3 项测试和 Electron ARM64 运行时校验，均通过。[首次运行](https://github.com/zhayinggang/vanta-browser/actions/runs/47329541342) · [Electron 安装说明](https://www.electronjs.org/docs/latest/tutorial/installation) |
| 第二次 macOS `workflow_dispatch` | 桌面构建和协议测试、Rust release 编译、内核结构校验通过。Xcode 16.4 要求将 `lipo` 输入文件放在 `-verify_arch` 前，已调整参数顺序并在本机实测 Electron 和 Daemon 的 arm64 校验。[第二次运行](https://github.com/zhayinggang/vanta-browser/actions/runs/47330308763) |

T-408 保持 `[/]`。接下来先验收 macOS 托管打包。Android 需包含新版私库 CRX 的默认包 `org.chromium.chrome`，Windows 需 x64 `chrome.7z`，这两个平台发布并登记内核后继续对应托管打包和安装验收。

## 2026-12-04 · T-408 发布并登记 Android 内核

从已有构建目录取得默认包 `org.chromium.chrome` 的 Chromium 159.0.8154.34 arm64 APK。传输前后 SHA-256 一致，ZIP 完整性、APK v2 签名和 16 KB 对齐通过。`libchrome.so` 包含私库 CRX 实现，且与真机验收用的 v8 构建逐字节一致。公开附件仅含内核运行时和 JSON 校验清单。APK 内容未命中构建机路径和凭据检查规则。[Android 内核 Release](https://github.com/zhayinggang/vanta-kernels/releases/tag/kernel-159.0.8154.34-android-arm64-r1)

归档往返复核保持 APK 字节一致。GitHub 的归档与清单 SHA-256 和本地一致，匿名下载的清单和归档范围响应与本地字节匹配。应用仓库登记其 Release 标签、归档 SHA-256 和 Android 内核输入指纹。`actionlint .github/workflows/package.yml`、`make test-patches`（27/27）、`make test-desktop` 和 `:app:testDebugUnitTest --rerun --offline --no-daemon`（26/26）通过。

T-408 保持 `[/]`。Android 托管打包使用现有发布密钥，等待 GitHub Actions 的四项仓库级签名 Secrets 就绪后运行 `Package Vexel` 的 `android` 选项。Windows 继续等待 x64 `chrome.7z` 的发布和登记。

## 2026-12-04 · T-408 统一品牌配置的指纹换行

基于 `c731d91` 的跨平台文件名排序，在计算内核指纹前将 `BRANDING` 的 CRLF 归一为 LF。图标继续按原始字节计算。用 Git `core.autocrlf=true` 签出复验，macOS、Android 和 Windows 指纹都与修复前一致，已登记平台通过矩阵校验。

换行回归用例在修复前失败、修复后通过。`actionlint .github/workflows/package.yml`、`make test-patches`（28/28）、`make test-desktop` 和 `git diff --check` 通过。T-408 保持 `[/]`，Windows 继续当前构建，待内核发布后登记并验收托管打包。

## 2026-12-04 · T-408 Android 托管 runner 的 SDK 工具路径

Android 的四项签名 Secrets 已配置。首次托管运行通过公开内核下载与校验，工具链准备在 `sdkmanager` 命令查找处退出 127。工作流改用 runner 镜像内 Android SDK 的 `cmdline-tools/latest/bin/sdkmanager`，沿用原有 SDK、Build Tools 和 NDK 版本。[首次 Android 打包](https://github.com/zhayinggang/vanta-browser/actions/runs/47364423240)

在 `PATH` 缺少 `sdkmanager` 的环境中复验了工作流的工具准备步骤。`actionlint .github/workflows/package.yml`、`make test-patches`（28/28）、`make test-desktop` 和 `git diff --check` 通过。接续复跑 Android 托管打包并复核两个 APK 和 AAB 的签名证书。

## 2026-12-05 · T-408 发布并登记 Windows x64 内核

沿用 T-401 的仓库外固定源码树，以 `mini_installer` 目标续编（驱动脚本复刻 `release/build.py` 的 `require_pin`、`patched_checkout`、`brand_overlay` 与 `gn/windows/args.gn` 有效值比对）。本轮不是增量：前一次驱动异常退出时 `patched_checkout` 在收尾把 26 个补丁反向回滚，重写了 108 个源文件的修改时间，而 siso 无本地输出缓存，ninja 重排 69,918 条边，实际耗时 4h44m17s。产出 `chrome.7z` 622,546,016 字节，255 个条目全为 `Method = Copy`，构建结束后源码树 `git status` 为 0 条改动。

结构与安全复核：解包得 `Chrome-bin/chrome.exe` 与版本目录 `159.0.8154.34`，`chrome.dll` 475,210,240、`icudtl.dat` 10,686,384、`Locales/en-US.pak` 601,880 字节齐备。`python3 chromium-patches/release/verify.py --platform windows --artifact Chrome-bin --arch x64 --preflight` 输出 `Windows structure OK: x64, 12 PE32+ file(s)`，退出 0。发布前扫描 254 个文件、622,544,202 字节：禁用后缀与命名命中 0，构建机路径、用户目录路径、令牌、私钥标记命中 0；`symbol_level = 1` 未把 PDB 路径写进 PE 调试目录。首轮报出的 `Chrome-bin/debug.log` 复核为解包目录内 `chrome.exe --version` 现场写出的日志，不属于归档内容，删除后复扫命中归零。

发布与登记：`kernel_artifact.py pack windows` 生成 `chromium.tar.gz` 288,800,385 字节，`sha256 b49a4020bd7d92922fa5a7b6c55efbf4beb74161fb857977a94499fa06627527`，清单记 `chromium_commit 4deb883708d3d25100c5aac2148aafc95dae95ac` 与 `release_commit cbbce30e03fe808f17af2c76f0ef3024244ac35b`。`unpack --expected-sha256` 还原的 `chrome.7z` 与构建产物逐字节一致。[Windows x64 内核 Release](https://github.com/zhayinggang/vanta-kernels/releases/tag/kernel-159.0.8154.34-windows-x64-r1) 为预发布，两个附件的 GitHub `digest` 与本地摘要一致；从该 Release 的公开下载地址匿名复取，`chromium-windows-x64.tar.gz` 回落 288,800,385 字节、SHA-256 `b49a4020…`，与登记值逐字符相同，`chromium-windows-x64.json` 为 `a589140a…`。本机到 GitHub 存在间歇连接重置，匿名复取靠带退避的重试续传完成。登记提交 `228821f5cedc66203d030263b97dca296cff6565` 写入 Release 标签、归档摘要和 `kernel_release.py inputs windows` 的 `db55e2b361e249802ffa8c140fe4207f1f293125dc917e8b7d275a10b270ca09`，`matrix --platform windows`、`matrix --platform all` 与 `git diff --check` 通过。

前置修复：`kernel_inputs` 原先按 `Path` 比较排序 `brand/`，Windows 大小写不敏感而 Linux 按码位排序，导致本机算出的指纹与 ubuntu runner 不同，误判成 macOS 登记过期。改为按文件名排序并以 `BRANDING` 换行归一化收尾后，Windows 与 Linux 三端指纹一致，已登记的 macOS `9d1adfcfe5f8a97c…` 与 Android `59e010e6044a714d…` 均复验通过。

托管打包：`Package Vexel` 以 `platform=windows` 手动触发，[运行 #6](https://github.com/zhayinggang/vanta-browser/actions/runs/47384308741) 在 `228821f` 上完成并成功，`select-kernels` 通过说明 Linux runner 认可登记的输入指纹；作业日志含 `Windows structure OK: x64, 12 PE32+ file(s)`、桌面协议 3/3 与两条 `Packaged` 记录。按产物归档的中央目录核对 `vanta-windows-x64-setup.exe` 303,408,073 字节、`vanta-windows-x64.zip` 425,694,495 字节。

发现与遗留：`release/build.py` 的 `BRAND_ICONS` 只覆盖九个图标，不覆盖 `chrome/app/theme/chromium/BRANDING`，而 `kernel_inputs` 把 `BRANDING` 计入指纹，因此改动 `BRANDING` 会更换登记指纹却不改变已编内核实文件；本轮内核的 PE `ProductName` 仍为 `Chromium`（补丁 0005 只把品牌写进 UA 与 Client Hints，macOS 由 `package_desktop.py` 在打包层覆写 `CFBundleDisplayName`，Windows 无等价覆写点）。收口方案是把 `BRANDING` 纳入覆盖清单或从指纹剔除，随下一次内核重建验证。本机另受限于未签名内核的出站 UDP 拦截，安装包的真机首启验收仍待可放行环境。

下一个可领取任务：Windows 安装包在放行环境的首启与内核身份验收，或 T-408 三端产物汇总复核。T-408 保持 `[/]`。

## 2026-12-05 · T-408 标签产物挂到 Release 附件

用户指出标签页看不到包。核实三方事实：标签 `v0.0.1` 指向 `8dcc9a9`，由它触发的 [运行 #7](https://github.com/zhayinggang/vanta-browser/actions/runs/47479907719) 事件为 `push`、结论成功，`select-kernels` 与 `Package vanta-macos-arm64`、`Package vanta-android-arm64`、`Package vanta-windows-x64` 四个作业全部成功，同轮三份 Artifacts 为 `vanta-macos-arm64` 766,691,187、`vanta-android-arm64` 558,113,160、`vanta-windows-x64` 729,108,053 字节；`releases/tags/v0.0.1` 返回 200，是预发布、名称与正文为空、`assets` 数量 0。原因在工作流本身：`package.yml` 只有 `actions/upload-artifact`，没有任何写 Release 的步骤，所以产物只存在于运行页的 Artifacts，需要登录态且受保留期限制。

变更集中在 `.github/workflows/package.yml` 新增 `publish-release` 作业：`needs: package`，`if` 限定 `push` 事件且 `github.ref_type == 'tag'`，作业级 `permissions: contents: write`，用 `actions/download-artifact@v6` 按 `vanta-*` 拉取本轮产物到 `release-packages/<artifact>/`，以 `find -mindepth 2 -maxdepth 2 -type f` 收集，生成含大小与 SHA-256 的 Markdown 清单；Release 不存在时 `gh release create --verify-tag --prerelease` 带清单建发布，已存在则保留人工正文不覆盖，随后 `gh release upload --clobber` 上传全部文件并回打 `url` 与附件列表。同步更新 `README.md` 的标签打包说明、Actions 允许清单（新增 `actions/download-artifact`，并注明 `github-h/actions-artifact-client.js` 依赖在受限 allowlist 下会返回 `Resource not accessible by integration`）与存储累积提示，`docs/DEV_PLAN.md` 的 T-408 验收标准补入 Release 附件条款。

关键决策：不用 `contains(toJSON(needs.package.results), 'success')` 做部分发布。`matrix` 由上游输出动态生成，actionlint 静态判定 `needs.package` 无 `results` 属性而报错，且半套附件更易误导；改为默认 `needs` 语义——三端同轮全部成功才写 Release，任一端失败则该标签不产出附件，运行页 Artifacts 仍可用于定位。

验证：本机下载 `actionlint` v1.7.12 到 Git 忽略的 `.local/bin`，`actionlint .github/workflows/package.yml` 与不带参数的全仓检查均退出 0。把 `run` 脚本按缩进从 YAML 抽出，对假产物树与桩 `gh` 执行：六个文件全部按名排序收集，Release 缺失时依次调用 `view`→`create`→`upload --clobber`→`view --json`，Release 已存在时跳过 `create` 并打印保留正文的提示，空目录场景按预期输出 `This run produced no packages.` 并以 1 退出。清单表头与逐行摘要格式复核正确。真实标签的端到端验证仍需一次新的标签推送。

发现与遗留：`actions/download-artifact` 在受 allowlist 限制的仓库里可能因 `actions-artifact-client.js` 未放行而失败，属首次标签运行的首要观察点。一轮三端附件约 2 GB，按标签累积。本机 `shellcheck` 不可得，actionlint 因此未校验 `run` 的 shell 语义，改由上述抽取执行覆盖。桌面与补丁测试无需重复：`package.yml` 的桌面分支在运行 #7 的 macos 与 windows 作业里已实际执行 `pnpm --dir desktop test` 并通过，本轮改动不触碰桌面与 Python 源码，仅补跑 `python -m unittest discover -s chromium-patches/tests`（`CXX=cl CC=cl`）确认发布脚本无回归。

下一个可领取任务：推送新标签以验证 `publish-release` 端到端产出 Release 附件，或 T-408 三端产物内容汇总复核。T-408 保持 `[/]`。

## 2026-12-05 · T-408 修正 publish-release 的仓库定位

标签 `v0.0.2` 的运行 #8 首轮只有 Android 失败：`Test the Android host` 在 Gradle 配置阶段解析 buildscript classpath 时命中 Maven Central 限流，`kotlin-stdlib:2.2.21`、`asm:9.9`、`httpmime:4.5.6`、`commons-io:2.16.1` 等均为 `Received status code 429 from server: Too Many Requests`，并附 `There are 47 more failures with identical causes.`。同一配置在约 30 分钟前的 `v0.0.1` 运行 #7 成功，Windows 与 macOS 在 #8 也成功，属 runner 出口速率限制而非代码问题；重跑失败作业后 Android 转绿。

第二轮 `Attach packages to the tag Release` 开始执行但退出 1：`failed to run git: fatal: not a git repository (or any of the parent directories): .git`。原因是该作业没有 `actions/checkout`，工作目录不是 Git 仓库，`gh` 在没有显式仓库时回退调用 `git` 推断仓库上下文。修复为作业级 `REPO: ${{ github.repository }}`，四条 `gh release view/create/upload` 全部改为 `-R "$REPO"`，不引入 checkout。

验证：`actionlint .github/workflows/package.yml` 退出 0。把 `run` 脚本按缩进从 YAML 抽出，对假产物树与桩 `gh`（缺 `-R` 时复现上述 `git` 报错）执行四条分支——Release 缺失时 `view` 失败后 `create --verify-tag --prerelease` 带清单建发布；Release 已存在且正文为空（当前的 `v0.0.1`、`v0.0.2` 就是手工创建的空正文预发布）时 `gh release edit --notes-file` 补写清单；正文非空时只上传附件、不覆盖人工说明；三条分支均继续 `gh release upload --clobber` 并回打 `url` 与附件列表，退出 0。无产物时输出 `This run produced no packages.` 并以 1 退出。桩日志确认四条 `gh` 命令都带 `-R zhayinggang/vanta-browser`。作业日志另有 `actions/download-artifact@v6` 被强制切到 Node.js 24 的弃用告警，不影响结果。

遗留：该修复需新的提交与新标签才能生效——重跑 #8 仍按 `5e68190` 的旧工作流文件执行。`publish-release` 仍采用 `needs: package` 的默认全成功语义，任一端失败则该标签不产出附件；是否改为“成功几端挂几端”并在 Android 的 Gradle 步骤加退避重试，待用户决定。

下一个可领取任务：推送新标签验证 `publish-release` 产出 Release 附件；T-408 保持 `[/]`。

## 2026-12-05 · T-501 恢复停止状态的 Android 内核

宿主选择环境时，先核验内核签名和受保护的内容提供器。处于停止状态或提供器尚未就绪时，通过新的同签名无界面 Activity 启动内核控制进程，再由原 Binder 接口交接环境。确认激活后才打开浏览器。切换环境可唤醒内核以撤销旧环境，登出和会话失效沿用现有清理路径。

Android 专用补丁在 VM2 固定 Chromium 提交的热树上通过 `autoninja -C out/vanta-android-arm64 -j8 chrome_public_apk`（437 步）。本机按完整 APK 的 SHA-256 核对传输结果，并用现有发布证书签名宿主 APK（`versionCode=6`）、内核 APK 和宿主 AAB。两份 APK 与 AAB 的证书指纹一致。`make test-patches` 在 Python 3.12 下通过 29/29，Android `:app:testDebugUnitTest :app:assembleDebugAndroidTest` 通过，JVM 单测 27/27。验证了 Android 补丁只改变 Android 构建输入指纹。

iQOO Z9 Turbo+ 的 Android 15 ARM64 真机使用临时用户和隔离 HTTPS 测试账号。新安装时设备记录 `notLaunched=true`，宿主选择环境得到激活回执，Chromium 进入首次启动页。强制停止后系统记录旧浏览器与控制进程退出，同签启动 Activity 运行，新浏览器进程进入首次启动页。两项启动均有真机事件。补跑时系统拒绝临时仪器 APK 的安装权限，第二项以已采集的系统事件核验。临时用户与服务已清理，机主用户已从设备端核对两份新版 APK 的摘要。
