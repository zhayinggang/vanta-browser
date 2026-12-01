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
