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
