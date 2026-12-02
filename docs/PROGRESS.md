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
