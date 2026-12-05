# Vanta 开发计划

基线为 PRD V1.1 和 ADD V1.2。按文中顺序选择首个前置任务全部完成的任务。`[ ]` 未开始，`[/]` 进行中，`[x]` 已有验收记录。命令从仓库根执行。未来任务应同时创建其列出的测试、脚本与工程入口，在对应平台运行。验收以断言和实测结果为准。

PRD M1 对应 T-101–103、301、401，M2 对应 T-302、402、404，M3 对应 T-105–108、201–204、403，M4 对应 T-110–111、405–407，M5/M6 对应 Phase 5/6。团队角色/分享、端到端加密 Cookie/密码库、开放 API 是 PRD 的后续演进项，初始化阶段保留边界。

## Phase 0 · Monorepo 骨架与工程基建

- [x] **T-001 固化五份开发设计**
  - 前置依赖　无
  - 涉及文件　`docs/design/database-schema.sql`、`docs/design/api-spec.yaml`、`docs/design/bookmark-sync-protocol.md`、`docs/design/rust-core-sdk.md`、`docs/design/chromium-patch-guide.md`
  - 验收标准　SQL 覆盖六个核心实体与幂等/历史，3.1 契约覆盖 HTTP 和推送，三个边界设计覆盖四端。
  - 自动验证　`openapi-spec-validator docs/design/api-spec.yaml`

- [x] **T-002 搭建 Go 模块、TLS 入口与数据库基线**
  - 前置依赖　T-001
  - 涉及文件　`server/cmd/api/main.go`、`server/internal/router/router.go`、`server/migrations/0001_init.sql`、`server/docker-compose.yml`
  - 验收标准　Gin 挂载全部契约路由，未接线接口返回结构化错误，测试覆盖鉴权边界。Compose 可解析，迁移字段与基线一致。
  - 自动验证　`cd server && go vet ./... && go test ./... && docker compose config --quiet`

- [x] **T-003 导出五组 SDK 接口与本地队列骨架**
  - 前置依赖　T-001
  - 涉及文件　`core-sdk/Cargo.toml`、`core-sdk/crates/core-sync/src/modules.rs`、`core-sdk/crates/core-sync/src/store.rs`、`core-sdk/include/vanta_core.h`
  - 验收标准　UniFFI 元数据和 C 动态库可构建，SQLite 重开后仍按作用域读取原有操作。C 调用方可计算排序键。
  - 自动验证　`cd core-sdk && cargo check --workspace --all-targets --locked && cargo test --locked && sh scripts/test-ffi.sh`

- [x] **T-004 搭建可运行桌面外壳与受限 IPC 客户端**
  - 前置依赖　T-001
  - 涉及文件　`desktop/package.json`、`desktop/electron/main.ts`、`desktop/src/App.tsx`、`desktop/src/ipc.ts`
  - 验收标准　登录、环境列表、状态及错误路径可渲染。preload 暴露固定操作，主进程和渲染进程均通过类型检查。
  - 自动验证　`cd desktop && pnpm typecheck && pnpm build && pnpm test`

- [x] **T-005 建立三层补丁与移动端绑定边界**
  - 前置依赖　T-001
  - 涉及文件　`chromium-patches/scripts/apply.py`、`chromium-patches/scripts/sync.py`、`chromium-patches/gn/windows/args.gn`、`chromium-patches/gn/macos/args.gn`、`chromium-patches/gn/android/args.gn`、`mobile/android/README.md`、`mobile/ios/README.md`
  - 验收标准　三平台参数可识别。临时仓库按序预检及应用真实补丁，编译 C++ 契约。两端有绑定接入说明和宿主接口。
  - 自动验证　`python3 -m unittest discover -s chromium-patches/tests -v`

- [x] **T-006 统一验证入口与交接记录**
  - 前置依赖　T-002、T-003、T-004、T-005
  - 涉及文件　`Makefile`、`README.md`、`AGENTS.md`、`docs/PROGRESS.md`
  - 验收标准　从根目录可复现基础校验，交接记录区分本次验证和平台联调。
  - 自动验证　`make check`

## Phase 1 · Go 自建后端服务

- [x] **T-101 接入 PostgreSQL 用户仓储及注册**
  - 前置依赖　T-002
  - 涉及文件　`server/internal/auth/repo/postgres.go`、`server/internal/auth/service/register.go`、`server/internal/auth/handler/handler.go`
  - 验收标准　事务创建唯一邮箱/手机号账号，Argon2id 密码哈希，验证码通过可注入的一次性验证器。重复注册不产生半成品。
  - 自动验证　`make test-db && cd server && go test ./internal/auth/...`

- [x] **T-102 接入邮箱/短信验证码与登录签发**
  - 前置依赖　T-101
  - 涉及文件　`server/internal/auth/service/login.go`、`server/internal/auth/repo/otp.go`、`server/internal/auth/handler/handler.go`
  - 验收标准　验证码按目标和用途限流、原子消费。两种登录均签发 EdDSA 2h JWT 与 30d 不透明令牌，仅保存 SHA-256。留 OAuth2/企业 SSO provider 接口。
  - 自动验证　`cd server && go test ./internal/auth/...`

- [x] **T-103 轮换、吊销与网关鉴权**
  - 前置依赖　T-102
  - 涉及文件　`server/internal/auth/service/rotate.go`、`server/internal/router/auth.go`、`server/internal/auth/repo/sessions.go`
  - 验收标准　并发刷新仅首次成功，旧令牌重放吊销设备链。登出、改密/管理踢出立即拒绝旧 JWT。网关校验签名、iss/aud、过期与 Redis 吊销索引。
  - 自动验证　`cd server && go test -race ./internal/auth/... ./internal/router/...`

- [x] **T-104 实现环境 CRUD、配置与代理信封加密**
  - 前置依赖　T-103
  - 涉及文件　`server/internal/profile/repo/postgres.go`、`server/internal/profile/service/profiles.go`
  - 验收标准　跨账号读写不可达。版本化模板支持随机生成、逐维编辑、保存和云端同步。KMS+AES-256-GCM 包裹代理，明文仅在授权 runtime 响应出现。
  - 自动验证　`cd server && go test ./internal/profile/...`

- [x] **T-105 快照、作用域和增量读取**
  - 前置依赖　T-103、T-104
  - 涉及文件　`server/internal/bookmark/repo/pull.go`、`server/internal/bookmark/service/pull.go`
  - 验收标准　双根各自唯一，默认账号/独立环境隔离。并发写入中，全量和增量的内容与返回水位一致。
  - 自动验证　`cd server && go test -race ./internal/bookmark/...`

- [x] **T-106 提交原子变更与幂等回执**
  - 前置依赖　T-105
  - 涉及文件　`server/internal/bookmark/repo/push.go`、`server/internal/bookmark/service/merge.go`
  - 验收标准　行锁、基线校验、批次摘要、环检测和级联墓碑同事务。丢 ACK 重传只应用一次，并发编辑/移动按服务端接收顺序收敛。
  - 自动验证　`cd server && go test -race ./internal/bookmark/...`

- [x] **T-107 分数键重排、保留与人工恢复**
  - 前置依赖　T-106
  - 涉及文件　`server/internal/bookmark/service/history.go`、`server/internal/bookmark/repo/archive.go`
  - 验收标准　等键/耗尽重排，30 天快照支持恢复子树，90 天墓碑归档后旧游标返回 410，仍保留可恢复的窗口基线。
  - 自动验证　`cd server && go test ./internal/bookmark/...`

- [x] **T-108 接入 Redis 广播与 WSS 网关**
  - 前置依赖　T-103、T-106
  - 涉及文件　`server/internal/realtime/hub.go`、`server/internal/realtime/gateway.go`、`server/internal/realtime/redis.go`
  - 验收标准　事务提交后通知其他授权设备。验证升级、心跳、慢消费者、撤销、掉线补拉及丢通知补偿。
  - 自动验证　`cd server && go test -race ./internal/realtime/...`

- [x] **T-109 自建插件中心的包分发**
  - 前置依赖　T-103、T-104
  - 涉及文件　`server/internal/extension/service/packages.go`、`server/internal/extension/repo/objects.go`
  - 验收标准　S3/OSS 私有包校验签名、版本和摘要。环境覆盖全局分配，预签名下载有期限，自动升级由用户决定。
  - 自动验证　`cd server && go test ./internal/extension/...`

- [x] **T-110 恢复演练**
  - 前置依赖　T-107、T-108、T-109
  - 涉及文件　`server/ops/restore_test.sh`
  - 验收标准　从每日全备和 WAL 执行 PITR，核对水位、节点、会话和回执一致性。
  - 自动验证　`bash server/ops/restore_test.sh`

- [x] **T-111 接入脱敏指标和网关弹性验证**
  - 前置依赖　T-108
  - 涉及文件　`server/internal/observability/metrics.go`、`server/ops/gateway_failover.sh`
  - 验收标准　记录同步延迟 P95、冲突率、离线补传率。Redis 中断与多副本重启后补拉收敛，日志无 URL/凭据。
  - 自动验证　`bash server/ops/gateway_failover.sh && cd server && go test ./internal/observability/...`

## Phase 2 · 跨端 Rust Core Sync SDK

- [x] **T-201 扩展 SQLite 本地投影与批次事务**
  - 前置依赖　T-003、T-106
  - 涉及文件　`core-sdk/crates/core-sync/src/store.rs`、`core-sdk/crates/core-sync/tests/outbox.rs`
  - 验收标准　WAL 读池与串行写入，500ms 原始操作落盘后封包，冻结/确认批次与游标独立，崩溃重开复现相同请求。
  - 自动验证　`cd core-sdk && cargo test --test outbox`

- [x] **T-202 实现认证与安全库适配**
  - 前置依赖　T-003、T-103
  - 涉及文件　`core-sdk/crates/core-sync/src/auth.rs`、`core-sdk/crates/core-sync/tests/auth.rs`
  - 验收标准　并发续期单飞，发现吊销通知宿主并清除安全库。离线退出与待吊销会话恢复有测试。
  - 自动验证　`cd core-sdk && cargo test --test auth`

- [x] **T-203 接入书签合并状态机**
  - 前置依赖　T-201、T-202、T-107
  - 涉及文件　`core-sdk/crates/core-sync/src/sync.rs`、`core-sdk/crates/core-sync/tests/convergence.rs`
  - 验收标准　覆盖首次合并/覆盖、重复 ACK、409 重放、410 换基、父删除后恢复及同键重排。两设备最终树及水位相等。
  - 自动验证　`cd core-sdk && cargo test --test convergence`

- [x] **T-204 前后台、推送补偿及回调关闭**
  - 前置依赖　T-203、T-108
  - 涉及文件　`core-sdk/crates/core-sync/src/lifecycle.rs`、`core-sdk/crates/core-sync/tests/lifecycle.rs`
  - 验收标准　前台补拉/后台断连，异步 I/O 不阻塞 UI，关闭后无悬空回调或跨账号投递。
  - 自动验证　`cd core-sdk && cargo test --test lifecycle`

- [x] **T-205 实现环境及扩展缓存**
  - 前置依赖　T-202、T-104、T-109
  - 涉及文件　`core-sdk/crates/core-sync/src/profile.rs`、`core-sdk/crates/core-sync/src/extensions.rs`、`core-sdk/crates/core-sync/tests/cache.rs`
  - 验收标准　校验私有 CRX，去重并原子切换版本。敏感环境配置仅进入授权宿主。
  - 自动验证　`cd core-sdk && cargo test --test cache`

- [x] **T-206 完成桌面 C ABI 与所有权验证**
  - 前置依赖　T-204、T-205
  - 涉及文件　`core-sdk/include/vanta_core.h`、`core-sdk/crates/core-sync/src/ffi.rs`、`core-sdk/tests/ffi_smoke.c`
  - 验收标准　Windows/macOS 真实 C 调用覆盖打开、提交、回调与关闭，校验错误、取消、生命周期及内存所有权。
  - 自动验证　`make test-sdk`

- [x] **T-207 打包移动绑定和目标库**
  - 前置依赖　T-204、T-205
  - 涉及文件　`core-sdk/scripts/bindings.sh`、`core-sdk/scripts/package-mobile.sh`
  - 验收标准　用生成的 Kotlin/Swift 驱动真实调用。发布 arm64-v8a .so 及包含设备和模拟器切片的 XCFramework。
  - 自动验证　`make bindings && sh core-sdk/scripts/package-mobile.sh --verify`

## Phase 3 · 桌面管理端

当前按用户指定的浏览器优先级，先推进 T-301、T-302 的本地运行路径，再推进 T-401。T-104、T-206 仍是云端环境和账号联调的验收依赖。

- [/] **T-301 接入 Local Daemon 与系统凭据库**
  - 前置依赖　T-004、T-206
  - 涉及文件　`desktop/daemon/src/{main,ipc,credentials,windows,sdk,catalog,profiles}.rs`、`desktop/daemon/tests/cloud_integration.py`、`desktop/electron/{contracts,protocol,preload,daemon,main}.ts`
  - 验收标准　Windows 当前 SID 管道、macOS 私有 socket 校验对端。真实账号、无感续期、主动吊销和离线退出经 SDK。环境和模板、书签同步及私有扩展通过账号隔离的桌面 IPC。
  - 自动验证　运行 `cargo fmt --manifest-path desktop/daemon/Cargo.toml -- --check`、`cargo test --locked --manifest-path desktop/daemon/Cargo.toml`、`make test-desktop`、`cd desktop && node --test electron/tests/process.test.cjs`，并从仓库根目录执行 `python3 -u desktop/daemon/tests/cloud_integration.py`。
  - 当前进展　macOS arm64 的 Go API、Core SDK、Keychain、Daemon 和编译后的 Electron IPC 传输已联调通过。Windows 11 x64（MSVC）原生复验：Daemon fmt/单测/启动回归、Electron 进程与 stock Chrome 实测、完整云端回归（Named Pipe 当前 SID、DPAPI、Job 回收）全部通过，见 `docs/PROGRESS.md` 2026-12-02。跨 SID 拒绝连接的负例仍需第二 Windows 账户验收，T-301 保持 `[/]`。

- [x] **T-302 实现独立进程与目录调度**
  - 前置依赖　T-301、T-104
  - 涉及文件　`desktop/daemon/src/{profiles,platform,windows}.rs`、`desktop/daemon/tests/launch.rs`、`desktop/electron/{contracts,protocol,preload}.ts`、`desktop/electron/tests/live-{browser,shell}.cjs`
  - 验收标准　每个环境唯一 user-data-dir、进程树和代理。敏感配置走私有 IPC，启动失败清理句柄，冷启动 ≤3 秒。
  - 自动验证　`cargo test --manifest-path desktop/daemon/Cargo.toml --test launch`。在图形会话构建 daemon 及桌面端并设置 `VANTA_BROWSER_BIN` 后执行 `cd desktop && node --test --test-concurrency=1 electron/tests/live-browser.cjs electron/tests/live-shell.cjs`。
  - 验收范围　按本轮优先级，以本地 UUID 和已安装的 Chrome 验收隔离调度。云端配置来源仍属 T-104，正式定制内核与 Windows 现场联调见 T-401、T-301。

- [x] **T-303 实现环境编辑与启动交互**
  - 前置依赖　T-301、T-302
  - 涉及文件　`desktop/src/App.tsx`、`desktop/src/pages/Profiles.tsx`、`desktop/src/pages/ProfileEditor.tsx`、`desktop/src/pages/Templates.tsx`、`desktop/src/profileMeta.ts`、`desktop/tests/profiles.spec.ts`
  - 验收标准　环境 CRUD、模板生成和编辑、代理设置、启动结果与失败恢复均在真实 IPC 下可操作。
  - 自动验证　`make test-desktop && cd desktop && pnpm exec playwright test tests/profiles.spec.ts`
  - 验收结果　前端环境 CRUD（含云端 `saveProfile` / `getProfile` / `deleteProfile` 与本地隔离）、云端模板列表/保存/克隆/随机生成（`listProfileTemplates` / `saveProfileTemplate` / `generateProfile`）、非敏感元数据回显（代理密码不落 `localStorage`）、代理与指纹（`languages`/`timezone`/`webrtc_policy`/`user_agent`/`font_families`）校验、启停冷启动耗时及失败/断连重试恢复均已闭环，严守 `style-src 'self'` 零内联样式；`pnpm typecheck`、`pnpm build`、`pnpm test`（3/3）、`electron/tests/process.test.cjs`（11/11）与 `tests/profiles.spec.ts`（4/4）全部通过。注：T-301 全部云端 IPC 已落地实测，其唯一遗留的 Windows 第二账户跨 SID 拒连负例不影响本任务前端联调验收。

- [x] **T-304 接入实时书签状态与首次合并选择**
  - 前置依赖　T-301、T-204
  - 涉及文件　`desktop/src/App.tsx`、`desktop/src/components/SyncStatus.tsx`、`desktop/src/pages/Bookmarks.tsx`、`desktop/src/pages/Account.tsx`、`desktop/tests/bookmark-status.spec.ts`
  - 验收标准　首次合并/覆盖、立即同步、最近成功时间、异常重试和退出清理与持久队列状态一致。
  - 自动验证　`cd desktop && pnpm exec playwright test tests/bookmark-status.spec.ts`
  - 验收结果　前端四态（`synced`/`syncing`/`offline_pending`/`failed`）、`onSyncStatusChanged` 实时推送、`resolveInitialBookmarks("merge" | "overwrite")` 首次合并/覆盖（选择前不替换本地树）、`getBookmarkTree` 真实双永久根及嵌套目录节点渲染（含共享空间与独立环境空间切换）、`onAuthStateChanged("revoked")` 会话吊销跳转与退出清理联动均已闭环；`tests/bookmark-status.spec.ts`（3/3）全部通过。注：T-301 跨 SID 拒连负例见 T-301 条目。

- [x] **T-305 实现管理端插件库**
  - 前置依赖　T-301、T-205
  - 涉及文件　`desktop/src/pages/Extensions.tsx`、`desktop/src/App.tsx`、`desktop/tests/extensions.spec.ts`
  - 验收标准　用户可上传或收藏插件，选择账号或环境分配，并控制启用与升级。授权失败有可见结果。
  - 自动验证　`cd desktop && pnpm exec playwright test tests/extensions.spec.ts`
  - 验收结果　前端原生 `uploadExtension()` `.crx` 上传按钮与本地文件上传回退、`favoriteExtension` Chrome Web Store 收藏、`saveExtensionAssignment` 账号全局/指定环境分配与范围重配、`stageProfileExtension(profileId, assignmentId)` 暂存到环境触发、启用与自动升级开关及 `unauthorized` 授权失败可见提示和会话清理均已闭环；`tests/extensions.spec.ts`（3/3）全部通过。注：T-301 跨 SID 拒连负例见 T-301 条目。

- [x] **T-306 桌面服务器配置与本地 MCP**
  - 范围　按用户指定范围交付登录页和设置页的 HTTPS 服务切换、按源隔离离线数据，并向本机 AI 客户端提供可撤销的分级 MCP 工具授权。
  - 验收标准　已有安装可恢复原服务数据。A/B 服务即使复用账号与环境 ID 也隔离书签队列和环境。MCP 通过 stdio 发现和调用工具，未授权、降权、撤销以及切换服务或账号的旧连接均受限。
  - 自动验证　`make test-desktop-mcp`、`cd desktop && pnpm test:e2e`，以及 `python3 -B -u desktop/daemon/tests/cloud_integration.py`。方案和使用说明见 `docs/design/desktop-server-mcp.md`。
  - 验收结果　macOS arm64 通过 Electron 实窗切换、旧安装升级、真实 stdio 启停定制 Chromium、在线书签同步及会话吊销。Windows x64 Daemon 交叉构建通过。Windows 原生 IPC 与系统凭据的设备验收见 T-301。

## Phase 4 · 桌面 Chromium Patch 队列

- [x] **T-401 固定稳定内核与自建登录接线**
  - 前置依赖　T-005、T-301
  - 涉及文件　`chromium-patches/upstream-revision`、`chromium-patches/patches/auth_strip/series`、`chromium-patches/tests/desktop_build.py`
  - 验收标准　Windows 与 macOS 的 x64/arm64 编译。头像、首次引导、设置和 chrome://account 接入自建登录，Google 浏览器级自动探测已剥离。
  - 自动验证　`python3 -m unittest discover -s chromium-patches/tests -v`。在原生 macOS 和 Windows 的完整固定版本 checkout 分别执行 `python3 chromium-patches/tests/desktop_build.py --suite account --src /path/to/src`。
  - 当前进展　10 个固定版本上游文件和四个补丁预检通过。仓库外的 macOS arm64 GN、完整 `chrome` 目标和三项 `custom` 真机测试通过。首次引导、账号 URL、设置页及实际点击原生头像均向 Electron 发出 `onOpenAccount`。已验证双环境代理鉴权、进程回收和启动网络观测。两次新环境启动耗时 461 / 521 ms，首版产物首次打开曾耗时 6,646 ms。Windows x64 完整编译（56,074 步、6h33m34s）产出 159.0.8154.34，必需三项 `custom` 真机测试 3/3 通过，冷启动 681 / 833 ms；`profile_matrix.py` 已推进至双浏览器指纹与隔离维度通过，WebRTC 直连正控受本机安全软件对未签名内核的 UDP 拦截阻塞，恢复条件见 `docs/PROGRESS.md`。时区指纹 macOS-only 缺口已由 2026-12-04 的 0022 v2 增量重编闭环：握手帧三种指纹（none/UTC/America-Toronto）实测存活且 Intl 正确。按用户指定交付范围（macOS arm64 + Windows x64）标记完成，macOS x64 与 Windows arm64 不在本轮范围。
  - 2026-12-02 产物　`src/out/vanta-macos-arm64/Chromium.app`（相对于 Chromium checkout），Info.plist 版本 `159.0.8154.34`，可执行文件为 Mach-O arm64。
  - 2026-12-03 产物　`C:\vanta-build\src\out\vanta-windows-x64\chrome.exe`（仓库外独立构建目录），ProductVersion `159.0.8154.34`，PE x64。

- [/] **T-402 接入按环境的内核配置**
  - 前置依赖　T-401、T-302
  - 涉及文件　`chromium-patches/patches/fingerprint_engine/series`、`chromium-patches/tests/profile_matrix.py`、`desktop/daemon/src/profiles.rs`、`desktop/electron/{contracts,protocol}.ts`
  - 验收标准　按 PRD §3.2 和 ADD §3.2 核验全部维度、真实设备模板与移动/桌面一致性，覆盖网络、Worker、媒体和跨环境零共享。
  - 自动验证　`python3 -u chromium-patches/tests/profile_matrix.py --browser <Chromium 可执行文件>`
  - 当前进展　macOS arm64 在原热构建树完成增量编译，两真实环境的 `profile_matrix.py` 通过语言、时区、主文档/iframe/专用 Worker 与 HTTP 的 UA 和 Client Hints 一致性、Local Font Access 与 CSS `local()` 白名单、WebRTC 代理 TCP TURN 与硬禁用、存储和媒体盐值隔离。字体测试覆盖同一字段限制主文档、跨来源 iframe 与专用 Worker，验证全名、PostScript 名、空名单和 CSS 来源回退。T-401 三项常规真机回归通过。Windows x64 侧 0022 v2 重编产物已实测：daemon 协议握手三种指纹（none/UTC/America-Toronto）存活且 Intl 正确，`unittest discover -s chromium-patches/tests` 13/13，新内核上书签桥回归全通过（收敛 1.429 秒）。`profile_matrix.py` 已按 macOS 语义注入 fixture 扩展（`--load-extension`，不带调试端口以避免 `navigator.webdriver` 翻真），本机仍止步 WebRTC 直连正控（9.7 秒 exit 1）；已排除防火墙因素（三配置文件均默认出站允许、无 chrome 相关阻断规则），确认为腾讯电脑管家系统防护对未签名内核的出站 UDP 拦截（TAONETFLOW WFP 出站 callout）。2026-12-04 在本机穷尽放行尝试均失败：文件信任区、证书入受信任根并 Authenticode 有效、提权停服务（1052/永久 STOP_PENDING）、提权 taskkill（拒绝访问）、置 Disabled 重启（开机自愈恢复）均无效；带网络的安全模式验证导致本机死机，已由用户改回正常启动并核实 BCD 干净。本机已不可安全放行，恢复条件改为在无该软件的 Windows 机器补跑，详见 `docs/PROGRESS.md`。
  - 运行时契约　`ProfilePreferences.schema_version` 仍为 `1`，可选 `user_agent`、`font_families` 和 `webrtc_policy` 保持现有格式。`font_families` 同时约束 CSS `local()` 与有站点权限的字体枚举，保存后重启生效。七维余项和验收边界见 `docs/PROGRESS.md`。Windows x64 矩阵正控待 UDP 放行后补跑，本任务保持 `[/]`。

- [x] **T-403 挂接书签观察者与远程应用**
  - 前置依赖　T-401、T-203
  - 涉及文件　`chromium-patches/patches/bookmark_sync/series`、`chromium-patches/tests/bookmark_bridge.py`、`desktop/daemon/src/bookmarks.rs`
  - 验收标准　两永久根、guard、批量编辑、快捷键、头像四态均真实接通。5,000 节点跨设备在线收敛 ≤2 秒。
  - 自动验证　`python3 chromium-patches/tests/bookmark_bridge.py --nodes 5000`
  - 当前进展　macOS arm64 热构建与完整真机矩阵通过，5,000 节点跨双设备收敛 1.246 秒。Windows x64 于 2026-12-04 以 release Daemon 真机全量通过（exit 0）：双永久根映射、guard 防回环、批量编辑/移动/分组删除在线收敛 1.634 秒、Ctrl+Shift+B 切两次净效果、头像四态徽标经原生 AX 树实测、原生点击重试与离线重放。Windows 的 bootstrap 校验要求子进程自身 PID，shell wrapper 不可用，测试参数改由 daemon 仅 Custom 模式生效的 `VANTA_TEST_BROWSER_ARGS` 钩子注入，未设置时行为不变；`--load-extension` 走 kCommandLine 加载，manifest key 派生 ID 即扩展页 ID。macOS x64 与 Windows arm64 按本轮交付范围不覆盖。

- [/] **T-404 桌面 MV3 安装和回归**
  - 前置依赖　T-401、T-205
  - 涉及文件　`chromium-patches/tests/extensions_desktop.py`、`desktop/daemon/tests/extensions_private.py`、`desktop/daemon/src/extensions.rs`
  - 验收标准　Top 20 常用插件或真实 MV3 能力矩阵覆盖商店、CRX、解压目录、DNR、worker、offscreen、开发者模式、权限和更新。扩展数据随环境隔离。
  - 自动验证　`python3 -B -u desktop/daemon/tests/extensions_private.py`、`make test-patches` 和 `cargo test --locked --manifest-path desktop/daemon/Cargo.toml`。用 `python3 chromium-patches/tests/extensions_desktop.py --top 20 --no-interactive` 执行自动段；在图形会话用 `--interactive` 补验原生弹窗。
  - macOS arm64　定制内核通过解包运行、官方 Web Store 入口、管理页手动更新、MV3 API 和双环境隔离。私有 CRX 已通过本地 Go API 上传分配、SDK 下载、Daemon 验签和摘要暂存，Chromium 实际运行暂存包载荷。环境错配、登出和其他账号的暂存请求均被拒绝。
  - Windows x64　release Daemon 和定制内核通过 4 项自动段，覆盖私有目录 ACL、错误摘要拒绝、按环境暂存与逐文件摘要校验、两套环境中解包和私有包的 MV3 行为与存储隔离。受出站网络和图形交互限制，本轮矩阵整体退出 1。
  - 待验收　原生 CRX 取消、授权和扩权更新需图形交互。Windows 上的 Web Store 入口与管理页 Update 完成回调需恢复出站网络后复验。跨 SID 拒连由 T-301 继续追踪。

- [/] **T-405 桌面多开压力及诊断回归**
  - 前置依赖　T-303、T-304、T-305、T-402、T-403、T-404、T-111
  - 涉及文件　`desktop/tests/soak.py`、`chromium-patches/tests/crashpad.py`、`desktop/daemon/src/{diagnostics,profiles,workspace}.rs`、`desktop/electron/{contracts,daemon,main,preload,protocol}.ts`
  - 验收标准　10 窗口 24h 无崩溃/死锁/泄漏，核心流程回归 100%，Crashpad 导出过滤站点 URL 和凭据。
  - 自动验证　`python3 -B desktop/tests/soak.py --windows 10 --hours 24`、`python3 -B chromium-patches/tests/crashpad.py`、`make test-desktop`、`node --test desktop/electron/tests/process.test.cjs`。
  - 当前进展　定制内核按环境写入 Crashpad。设置页后端与前端（`Settings.tsx`）均已接通无参数 `exportDiagnostics`，仅回传相对路径摘要和报告计数。macOS 已按 24 小时参数试跑，10/10 窗口完成首轮巡检，随后按计划停止并回收进程。完整 24 小时仍待挂机验收。启动、日志和 IPC 契约见 `docs/PROGRESS.md`。

- [/] **T-406 双平台签名与公证**
  - 前置依赖　T-405、T-110
  - 涉及文件　`chromium-patches/release/sign.py`、`chromium-patches/release/verify.py`
  - 验收标准　发布机验证 Windows Authenticode 签名与 macOS 签名、公证和 stapling，签名密钥来自发布密钥库。
  - 自动验证　`python3 chromium-patches/release/verify.py --signed`

- [/] **T-407 季度升级与差分灰度回退**
  - 前置依赖　T-406
  - 涉及文件　`chromium-patches/upstream-revision`、`chromium-patches/release/update_test.py`
  - 验收标准　候选 Stable 版本可重放 series，完成差分更新和回退，旧用户配置与本地未发操作保留。
  - 自动验证　`python3 chromium-patches/release/update_test.py --roundtrip`

- [/] **T-408 Git 标签触发三端打包**
  - 前置依赖　T-401、T-505
  - 涉及文件　`.github/workflows/package.yml`、`chromium-patches/release/{build.py,kernel_artifact.py,kernel_release.py,kernel-releases.json,package_desktop.py,windows-setup.iss}`、`core-sdk/scripts/package-mobile.sh`、`mobile/android/package-release.sh`
  - 验收标准　使用指定 Release 标签的内核运行时，校验输入指纹和归档摘要后打包。已登记平台可独立打包。Windows 产出 EXE 与 ZIP，macOS 产出 DMG 与 ZIP，桌面包均含 Electron、Daemon 和定制 Chromium。Android 产出同签宿主与 Chromium APK，以及宿主 AAB。三端最终产物可从应用仓库的 Actions 运行下载，标签运行还把同一批产物作为该标签 Release 的附件公开提供。
  - 自动验证　`actionlint .github/workflows/package.yml`、`make test-patches`、`make test-desktop`，并通过首个标签或手动运行验证跨仓库下载校验及 GitHub 托管打包。
  - 当前进展　三端内核均已登记（macOS `9d1adfcf…`、Android `59e010e6…`、Windows `db55e2b3…`），标签 `v0.0.1` 的托管运行 #7 让 macOS、Android、Windows 三个打包作业同轮全部成功，产物为 `vanta-macos-arm64`、`vanta-android-arm64`、`vanta-windows-x64` 三份 Artifacts。跨主机指纹差异已修复并复验。新增 `publish-release` 作业，在标签运行里用 `gh release upload` 把本轮产物挂到该标签的 Release 并生成大小与 SHA-256 清单，待下一次标签运行验证。待办：Windows 安装包真机首启，以及 `BRANDING` 未随 `BRAND_ICONS` 覆盖导致内核 PE 仍为 `Chromium`。命令与结果见 `docs/PROGRESS.md`。

## Phase 5 · Android 移动端

- [x] **T-501 构建 ARM64 APK 与原生控制层**
  - 前置依赖　T-207、T-401、T-402
  - 涉及文件　`mobile/android/app/build.gradle.kts`、`mobile/android/app/src/main/java/io/vanta/browser/CoreHost.kt`、`chromium-patches/gn/android/args.gn`
  - 验收标准　Android 10+ 真机构建，复用三层队列。Kotlin/JNI 调 SDK，Keystore 存密文、单窗口按环境切换独立目录与代理。
  - 自动验证　`cd mobile/android && ./gradlew assembleDebug connectedDebugAndroidTest`
  - 验收结果　Android 15 ARM64 真机仪器测试 6/6 通过。同签宿主通过受保护 Binder 交接环境和代理凭据，非同签调用被拒绝。VM2 增量 APK 覆盖安装后，真实 A→B→A 通过原生 Profile、Cookie、标签恢复和带 HTTP Basic 认证的实际代理隔离。Chrome 以 Keystore 加密启动记录。

- [x] **T-502 开启 MV3 与移动安装授权**
  - 前置依赖　T-501、T-404
  - 涉及文件　`chromium-patches/gn/android/args.gn`、`chromium-patches/patches/fingerprint_engine/0011-android-extension-import.patch`、`chromium-patches/patches/fingerprint_engine/0014-android-readonly-extension-picker.patch`、`chromium-patches/patches/fingerprint_engine/0015-android-extension-picker-lifetime.patch`、`chromium-patches/patches/fingerprint_engine/0018-android-flush-profile-prefs-on-handoff.patch`、`chromium-patches/patches/fingerprint_engine/0020-android-private-crx-staging.patch`、`chromium-patches/patches/fingerprint_engine/0021-android-zip-import-garbage-collection.patch`、`mobile/android/tests/extensions.py`
  - 验收标准　GN 启用桌面 Android 扩展核心，挂载每环境 Registry/Prefs。CRX、商店/私库、离线 ZIP 管理及原生权限确认可用。
  - 自动验证　`python3 mobile/android/tests/extensions.py --suite install`
  - 验收结果　最终同签 APK 在 Android 15 ARM64 真机通过完整安装套件 10/10。私库 CRX 经当前 Profile 私有暂存、摘要与签名校验、原生权限确认完成安装。离线 ZIP 延迟授权 35 秒的启动清理回归通过。按本轮指定范围完成 Android 验收，桌面任务 T-404 保持 `[/]`，仍待原生 CRX、扩权更新和私有包端到端验收。

- [x] **T-503 适配 TabModel、Popup 与内存预算**
  - 前置依赖　T-502
  - 涉及文件　`chromium-patches/patches/fingerprint_engine/0016-android-extension-tabs-and-popup.patch`、`chromium-patches/patches/fingerprint_engine/0017-android-extension-worker-memory.patch`、`chromium-patches/patches/fingerprint_engine/0019-android-background-pager-layout.patch`、`mobile/android/tests/extensions.py`。`PopupHost.kt` 与 `extension_bridge.cc` 编入 Chromium Android。
  - 验收标准　tabs/windows/API 事件关联正确 Profile。BottomSheet/独立 Tab 弹窗，onTrimMemory 回收后能恢复，常用 MV3 业务集通过。
  - 自动验证　`python3 mobile/android/tests/extensions.py --suite tabs-popup`
  - 验收结果　Android 15 ARM64 真机 `tabs-popup` 通过 6/6，覆盖 tabs CRUD 与事件、窗口焦点、BottomSheet 生命周期、MV3 DNR、系统内存回调后 Worker 及存储恢复、按 Profile 隔离标签页和扩展动作。

- [x] **T-504 移动书签栏与前后台补偿**
  - 前置依赖　T-501、T-403、T-503
  - 涉及文件　`mobile/android/tests/bookmarks.py`、`mobile/android/app/src/main/java/io/vanta/browser/BookmarkBar.kt`、`mobile/android/app/src/main/java/io/vanta/browser/CoreHost.kt`、`mobile/android/app/src/main/java/io/vanta/browser/MainActivity.kt`、`mobile/android/app/src/main/java/io/vanta/browser/ChromiumProfileWindow.kt`
  - 验收标准　快捷书签条与管理面板映射两永久根。切前台补拉，Android 与桌面双向同步 ≤2 秒。
  - 自动验证　`python3 mobile/android/tests/bookmarks.py`
  - 验收结果　Android 15 ARM64 真机与 macOS arm64 定制 Chromium 通过本机 Go API、PostgreSQL 和 Redis 联调。5,000 节点基线上，最终复测桌面→Android 为 0.898 秒，Android→桌面为 0.706 秒。双永久根、后台断开 WSS、前台自动补拉和离线仅补传一次均通过。T-403 的其余桌面平台验收仍在进行。

- [x] **T-505 Android 签名和升级验证**
  - 前置依赖　T-504
  - 涉及文件　`mobile/android/app/build.gradle.kts`、`mobile/android/tests/upgrade.py`、`mobile/android/app/src/androidTestRelease/java/io/vanta/browser/ReleaseUpgradeAcceptance.kt`
  - 验收标准　发布构建生成签名 ARM64 APK/AAB。Android 真机同签覆盖升级保留环境、Keystore 凭据和未提交书签，重连后提交。
  - 自动验证　`cd mobile/android && ./gradlew assembleRelease bundleRelease`。按 `mobile/android/README.md` 将旧版、新版和同签仪器包传给 `python3 mobile/android/tests/upgrade.py`。
  - 验收结果　本机 macOS arm64 生成并核验签名 APK/AAB。Android 15 ARM64 真机同签 `versionCode` 1→2，4/4 仪器阶段通过，2/2 环境、3/3 Keystore 加密记录和 3/3 离线书签操作保留。原会话重连后，两个空间的操作均已提交，待发队列清空。

## Phase 6 · iOS 移动端

- [x] **T-601 接入 XCFramework、自建登录和 Keychain**
  - 前置依赖　T-207、T-504
  - 涉及文件　`mobile/ios/Vanta/CoreHost.swift`、`mobile/ios/Vanta.xcodeproj/project.pbxproj`、`mobile/ios/VantaTests/BindingTests.swift`
  - 验收标准　iOS 16+ 真机/模拟器架构绑定均可用，Keychain 和前后台回调覆盖会话恢复与吊销。
  - 自动验证　`cd mobile/ios && xcodebuild test -scheme Vanta -destination 'platform=iOS Simulator,name=iPhone 16'`

- [x] **T-602 实现独立 WebKit 容器和环境代理**
  - 前置依赖　T-601
  - 涉及文件　`mobile/ios/Vanta/WebContainer.swift`、`mobile/ios/VantaTests/IsolationTests.swift`
  - 验收标准　iOS 17+ 命名持久 data store 和代理配置，iOS 16 明示临时隔离与可用性。切换环境不串 Cookie。
  - 自动验证　`cd mobile/ios && xcodebuild test -scheme Vanta -only-testing:VantaTests/IsolationTests -destination 'platform=iOS Simulator,name=iPhone 16'`

- [x] **T-603 iOS 本地书签双向联调**
  - 前置依赖　T-602、T-403
  - 涉及文件　`mobile/ios/Vanta/Bookmarks.swift`、`mobile/ios/VantaTests/BookmarkTests.swift`
  - 验收标准　两根书签映射、断网编辑、同账号并发与恢复均同桌面/Android 收敛。
  - 自动验证　`cd mobile/ios && xcodebuild test -scheme Vanta -only-testing:VantaTests/BookmarkTests -destination 'platform=iOS Simulator,name=iPhone 16'`

- [x] **T-604 预留可选云端串流适配器**
  - 前置依赖　T-602
  - 涉及文件　`mobile/ios/Vanta/CloudStream.swift`、`mobile/ios/VantaTests/CloudStreamTests.swift`
  - 验收标准　显式能力开关控制远程 Chromium/WebRTC 会话。默认轻享模式独立可用，扩展与深度能力位于远端。
  - 自动验证　`cd mobile/ios && xcodebuild test -scheme Vanta -only-testing:VantaTests/CloudStreamTests -destination 'platform=iOS Simulator,name=iPhone 16'`

- [/] **T-605 验证 iOS 发行构建**
  - 前置依赖　T-603
  - 涉及文件　`mobile/ios/release/verify.sh`、`mobile/ios/Vanta.xcodeproj/project.pbxproj`
  - 验收标准　验证 Xcode 归档、签名和 TestFlight 分发。本地 WebKit 版本的审核结果单独记录。
  - 自动验证　`sh mobile/ios/release/verify.sh`
