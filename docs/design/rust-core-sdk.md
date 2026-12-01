# 跨端 Core Sync SDK

对应 ADD §§3.4、4.2、5、8。桌面每个登录用户的 Local Daemon、Android 主 App 与 iOS App 各持一个 CoreClient。Chromium Browser 实例经本地桥接访问当前环境。服务器地址、SQLite 路径、设备标识来自受信宿主。Refresh Token 始终留在安全存储边界内。

## 类型和接口

`core-sdk/crates/core-sync/src/` 中的 Rust 类型与 UniFFI proc-macros 是移动绑定的接口源。Record 映射 Kotlin data class / Swift struct，带参数的枚举映射带关联值的联合类型。UUID 在 FFI 上传规范小写字符串，版本/时间毫秒用有符号 64 位，计数用无符号 32 位，二进制凭据用字节序列。配置中的端点必须为 HTTPS。移动端使用同版本库生成的绑定。[UniFFI 接口定义](https://mozilla.github.io/uniffi-rs/latest/proc_macro/index.html)

| 模块 | 调用与返回值 | 编码约束 |
| --- | --- | --- |
| SdkLifecycle | `init(config, storage, listener, network) → CoreClient`。`set_app_foreground(bool)`、`notify_network_changed(bool)`、`shutdown()` | 初始化在后台打开数据库、启用 WAL。关停幂等，阻止新工作，停止订阅并等待已提交的存储工作 |
| AuthModule | `login_password(account,password,device_info)`、`login_otp(target,code,device_info) → AuthSession`。`get_valid_access_token() → String`、`logout(clear_local_data)` | AuthSession 仅含账号、会话 ID 与截止时间。访问令牌只向受信原生调用方提供，UI 只获身份摘要 |
| BookmarkSyncModule | `get_bookmark_tree(scope_id) → [BookmarkNodeDto]`、`enqueue_local_ops(scope_id,ops)`、`trigger_sync_now(scope_id) → SyncResult`、`get_sync_status(scope_id) → SyncStatus` | 所有查询先从当前会话派生账号。ACK 与拉取游标独立。UI 由回调更新 |
| ProfileModule | `list_profiles() → [ProfileSummary]`、`get_profile_payload(profile_id) → ProfileRuntimeConfig`、`save_profile(req) → ProfileSummary` | UpsertProfileReq 的空 ID 表示创建。运行时代理密码通过安全 IPC 进入 Browser 进程，列表排除敏感载荷 |
| ExtensionModule | `list_assigned_extensions(profile_id) → [ExtensionItem]`、`ensure_crx_cached(crx_id,version) → 本地路径` | 相同 ID 优先采用环境分配，再检查 enabled。验证签名与 SHA-256，下载到临时文件并原子改名 |

五组 Trait 均有类型化签名。CoreClient 提供对应的模块句柄。骨架已经导出绑定元数据、创建 SQLite、建立生命周期和统一错误边界。网络模块接线进度见开发计划，未接入的传输返回 NotReady。Phase 2 在这些接口内实现认证与同步。

`BookmarkNodeDto` 包括 node_uuid、可空 parent_uuid、root_kind、Folder/Url、title、可空 url、rank_key、is_deleted、version、created_at_ms、updated_at_ms。`BookmarkPatchOp` 包含 Create(node)、Update(node_uuid,title,url)、Move(node_uuid,new_parent_uuid,new_rank_key)、Delete(node_uuid)。Create 上送时只序列化可写字段，服务端生成时间和版本。`BookmarkDelta` 带作用域版本、节点与 full 标志。`SyncResult` 包含 pulled_count、pushed_count、conflicts_resolved、new_version。HTTP 的 RFC 3339 时间在传输层转换为 UTC 毫秒。

## 宿主回调与线程

| 注入对象 | 方法 | 平台落点 |
| --- | --- | --- |
| SecureStorageProvider | get_secret(key) → 可空字节，set_secret(key,val)，delete_secret(key)，均可返回 SdkError | Windows CurrentUser DPAPI 密文放当前用户专属目录。macOS/iOS Keychain 限本应用访问。Android Keystore 保存不可导出的 AES 密钥，用随机 IV 的 GCM 加密令牌后保存密文 |
| SyncEventListener | on_auth_state_changed(state)，on_bookmarks_applied(scope_id,delta)，on_sync_status_changed(status) | 回调获得不可变值副本，在宿主主序列应用 UI/模型变化。代数失效、窗口销毁或登出即放弃旧回调 |
| NetworkStateProvider | is_online() → bool | OS 网络状态变化由宿主反向调用 notify_network_changed。在线只触发探测与补拉 |

凭据键包含服务 origin、账号、设备与会话身份。缺失键返回 None。系统锁定或权限失败返回 CryptoError，禁止降级明文。令牌临近到期时每条设备链只有一个 refresh Future。其他调用者等待并复用结果。在轮换响应持久化前保持旧状态锁，写安全库失败停止重试旧令牌并要求重新认证。吊销时清空内存访问令牌、系统库凭据，发布登录状态事件并关停 WSS。

SDK 自有 Tokio 多线程 runtime。FFI async 函数将网络任务交给 runtime，再 await JoinHandle。SQLite 和可能阻塞的系统凭据调用使用阻塞工作线程。WAL 模式每次只有一个写事务，读连接持短快照。生产池按账号共享，写入串行，设置 busy_timeout。事务/锁持有期间禁止回调宿主或等待网络。WSS、重试定时器与前后台事件共用取消代数。关停在后台排空在途任务，最后释放连接与回调。Swift 使用 async/await，Kotlin 使用 suspend。[UniFFI 异步与 trait](https://mozilla.github.io/uniffi-rs/latest/futures.html)

## 桌面 C ABI v1

`core-sdk/include/vanta_core.h` 声明当前可链接的纯函数。DLL/dylib 导出 unmangled C 符号，Windows 使用 cdecl。整型宽度来自 stdint.h。调用方先用 `vanta_core_abi_version()` 校验主版本。已提供 `vanta_core_rank_between(left,right,out)`，输入各 16 字节 ASCII，NULL 分别表示上下边界。调用方提供可写的 16 字节输出，结果不含 NUL，失败不改 out。相邻/相等返回 VersionConflict 并请求重排。

T-206 完成时在同一头文件增补下列异步契约。v1 结构带 abi_version、struct_size。新增尾字段兼容旧宿主。改签名或所有权需升主版本。

```c
typedef struct VantaClient VantaClient;
typedef struct { const uint8_t *ptr; size_t len; } VantaView;
typedef void (*VantaDone)(void *ctx, int32_t code, VantaView result);
typedef struct {
    uint32_t abi_version, struct_size;
    void *ctx;
    int32_t (*get_secret)(void *ctx, VantaView key, VantaView *value);
    void (*release_secret)(void *ctx, VantaView value);
    int32_t (*set_secret)(void *ctx, VantaView key, VantaView value);
    int32_t (*delete_secret)(void *ctx, VantaView key);
    uint8_t (*is_online)(void *ctx);
    void (*on_event)(void *ctx, VantaView event_json);
} VantaHostV1;
typedef void (*VantaOpened)(void *ctx, int32_t code, VantaClient *client);
int32_t vanta_open(VantaView config_json, const VantaHostV1 *host,
                   VantaOpened opened, void *ctx);
int32_t vanta_submit(VantaClient *client, VantaView request_json,
                     VantaDone done, void *ctx);
int32_t vanta_close(VantaClient *client, VantaDone drained, void *ctx);
```

同步返回 0 表示已受理，恰好一次完成回调。参数错误直接返回非零且不回调。Open 复制配置及回调表，opened 成功转移一个 owned handle。请求 UTF-8 JSON 使用 `{method,params}`，method 为上表 snake_case 方法名，返回值是该类型的 JSON。敏感方法只允许已认证 IPC 对端，daemon 将 UI 可见结果投影为摘要。SDK 在函数返回前复制所有借入请求，result 仅在回调期间有效。get_secret 用 NULL/0 表示不存在，成功返回非空时 SDK 复制后调用 release_secret 一次。禁止跨分配器释放、跨 ABI 抛异常或 panic。入口捕获可恢复 panic 并报告 Internal。宿主持有 ctx 至 drained 返回。close 与 submit 由宿主串行提交，close 只调用一次，拒收新请求，待在途回调完成后回收 handle。严禁在回调内阻塞等待关闭。

## 错误码和恢复动作

| C 值 | Rust / Swift / Kotlin 错误 | 来源与调用方动作 |
| --- | --- | --- |
| 0 | 成功 | 使用结果 |
| 1 | NetworkOffline | 操作留在 Outbox，收到联网事件后唤醒 |
| 2 | HttpTimeout | 相同在途批次重发 |
| 3 | Unauthorized | JWT 过期时最多静默刷新一次 |
| 4 | RefreshTokenRevoked | 401 refresh_token_revoked，清凭据并提示登录 |
| 5 | VersionConflict | 409 version_conflict 或 rank 耗尽，补拉/重排。连续失败提示重试 |
| 6 | StorageIoError | SQLite/磁盘失败，保留旧事务水位 |
| 7 | CryptoError | 系统安全库、解密或 CRX 校验失败，停止使用对应载荷 |
| 8 | InvalidArgument | 400 或非法调用参数，修正输入 |
| 9 | NotReady | 501 或模块尚未接线，保留数据 |
| 10 | Closed | 客户端已关闭，停止提交 |
| 11 | Internal | 捕获后台任务或内部错误，仅记录错误码 |
| 12 | SnapshotRequired | 410，保留本地层后全拉 |
| 13 | InvalidTree | 409 invalid_tree / batch_id_reused，停止原批次并交互处理 |
| 14 | Unavailable | 429/503，按 Retry-After 或退避重试 |
| 15 | Forbidden | 403，刷新权限并停止访问 |
| 16 | NotFound | 404，重新检查当前账号资源 |
| 17 | AlreadyExists | 409 already_exists，选择既有资源或修改冲突名称/版本 |

所有错误携带稳定类别。数据库错误文本、凭据、URL、完整书签及代理不得透传到遥测。兼容性回归需从真实 Swift/Kotlin 生成物和 C 调用方验证类型宽度、错误分支、线程切换、关闭竞态与内存所有权。
