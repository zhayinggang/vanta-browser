# Chromium 补丁与宿主集成

对应 PRD §§2–3、5–6 与 ADD §§3–5、7、9。Windows 10/11 x64/ARM64、macOS 13+ Intel/Apple Silicon 共享三层队列。Android 10+ ARM64 复用核心补丁并使用移动端 UI。iOS 使用独立 WebKit 容器。

## 队列和责任

| 顺序 / 路径 | 边界 | 联调验收 |
| --- | --- | --- |
| 1 · chromium-patches/patches/auth_strip/ | 浏览器级 Google Signin/Sync 自动启动及头像、设置、首次引导入口改接自建账号。保留用户主动访问网站的正常 OAuth 网页流程 | 新 Profile 和迁移 Profile 均可通过头像/首次启动唤起登录，吊销后同步失效。默认后台不连接 Google 账号和同步端点 |
| 2 · chromium-patches/patches/fingerprint_engine/ | Browser 从受保护 IPC 读取带版本的环境模板，按 Profile 分配独立进程树、存储目录、代理配置和内核配置快照，通过 Mojo 交给对应的渲染与网络进程 | 在自有回归页面验证主文档、子框架、Worker 与 HTTP 的配置一致性。覆盖 PRD §3.2 的 UA/CH、图形、音频、屏幕/触控、媒体设备、字体/语言/时区/位置、WebRTC 和存储维度 |
| 3 · chromium-patches/patches/bookmark_sync/ | BookmarkModelObserver 与 SDK/Daemon 消息转换、永久根映射、远程应用 guard、同步状态和手动重试 | 两窗口和离线重连不重复上报。书签栏默认可见，保留 Ctrl/Cmd+Shift+B，四态同步徽标能反映真实结果 |

每层用 `series` 逐行记录文件名。首批补丁提供可独立编译的账号宿主接口、按环境的配置描述及嵌套防回环 guard。具体 Chromium 工厂、服务注册和 UI 接线在 Phase 4/5。补丁只包含该层新增文件与必要上游接入点。平台适配使用各自 BUILD.gn 条件源集，原生 sandbox、Site Isolation、站点权限和扩展安装授权保持启用。

## 同步、应用和升级

1. 在专用 depot_tools/gclient 工作区取得 Chromium Stable 的 src checkout，记录该稳定标签解析出的 40 位提交。每季度候选升级先评估构建参数和平台最低版本的实测兼容性。开发仓库不承载上游源码。
2. 在独立干净 checkout 上执行 `python3 chromium-patches/scripts/sync.py /path/to/src <40位提交>`。脚本校验 HEAD 与工作树，使用 gclient 同步到该精确提交，再做补丁预检。Android 构建机的 .gclient 需包含 target_os = ['android']。Windows/macOS 分别使用匹配版本的 SDK 与签名工具。
3. `python3 chromium-patches/scripts/apply.py /path/to/src --check` 将 series 按顺序应用到临时 Git index，仅预检。去掉 --check 后一次性应用合并 diff。失败保留原工作树。变更顺序、冲突解决与基准提交一并进入内核升级记录。
4. 将对应 `chromium-patches/gn/{windows,macos,android}/args.gn` 复制到 src/out/vanta/args.gn，执行下列命令。桌面模板分别以 Win x64、Mac arm64 为例。另两套架构改 target_cpu。工具链或上游最低 OS 与目标矩阵不符时由该平台构建任务记录并处理。

```sh
gn gen out/vanta --fail-on-unused-args
gn args out/vanta --list --short
autoninja -C out/vanta chrome           # Windows / macOS
autoninja -C out/vanta chrome_public_apk # Linux 主机交叉编译 Android
```

Android args 明确开启 `enable_desktop_android_extensions = true`，由 GN 派生扩展核心 build flag。C++ 使用 `#include "extensions/buildflags/buildflag.h"` 和 `#if BUILDFLAG(ENABLE_EXTENSIONS_CORE)` 包围可移植核心。桌面工具栏、Views/Aura 和旧扩展 API 仍按平台门控。每个 pinned revision 以 gn args --list 和编译生成头文件核验实际门控。单开 GN 参数不能替代服务与 UI 适配。[上游 GN 定义](https://chromium.googlesource.com/chromium/src/+/HEAD/extensions/buildflags/buildflags.gni) · [上游 buildflags 说明](https://chromium.googlesource.com/chromium/src/+/HEAD/extensions/docs/buildflags.md)

## 桌面集成

Daemon 以当前用户权限维护每个 profile_id 唯一私有 user-data-dir 和独立子进程树。启动参数只带目录、必要进程参数与非敏感握手标识。Windows Named Pipe 限当前 SID 的 ACL。macOS 套接字置于 0700 私有目录且 socket 为 0600，同时校验对端身份与启动代数。首次握手将短期能力绑定至实际启动的进程和 profile_id。令牌、指纹 JSON 与代理账密经认证 IPC 下发，Refresh Token 只进入凭据库。

按环境挂载扩展解包目录、chrome.storage、Service Worker、Cookie 与网络服务。账号可共用经 SHA-256/签名验证的只读 CRX 缓存。首次安装、权限扩大及开发者加载遵循 Chromium 原生确认。覆盖商店、离线 CRX、解压目录、chrome://extensions、更新开关、MV3 Service Worker、DNR 和 Offscreen Documents。Web Store 的网页登录与浏览器级 Google 同步分别验证。

## Android 的生命周期与 JNI

- Android 内核构建在三层补丁队列之后追加 `patches/android/series`。用户在宿主选择环境时，宿主可通过同签名保护的无界面 Activity 启动处于停止状态的内核控制进程。宿主收到原 Binder 接口的激活回执后才打开浏览器界面。
- App 主进程在创建目标 Profile 后初始化 ExtensionSystem、ExtensionRegistry、ExtensionPrefs。Profile 目录独立承载 Extensions、chrome.storage、Cookie 与 worker 缓存。切换先停止旧订阅并冻结上下文，待新模型就绪再发布 active generation。前台订阅 WSS，切后台释放长连接。
- Kotlin/Java 在 UI 线程监听 TabModel/TabModelList。JNI 传 `profile_id, generation, tab_id, request_id` 值，避免将 Java Tab 下标或裸 WebContents 指针当稳定 ID。Native 端将 tabs.query/create/remove/update 和活动窗口关联到当前 Profile。只回传有权限的字段。导航、选择、关闭回调按稳定 ID 发事件，销毁/切环境时解绑，过时代数返回上下文已失效。
- chrome.action 图标列表经 JNI 分发到工具栏菜单。点选时由当前 Profile 的注册表解析扩展声明的 popup URL 并校验来源和启用状态。在 BottomSheetDialog 或独立 Tab 中托管该 Profile 的扩展 WebContents。关闭、Activity 重建、扩展卸载或 Profile 切换时释放 observer 与 JNI 引用。Popup 的权限、点击激活与 activeTab 生命周期遵循扩展运行时。
- CRX/商店/自建中心下载统一接原生签名校验，再通过 Material 权限确认返回 request_id。拒绝/旋转屏幕/重复回调最多完成一次。管理页保留开发者模式与本地 CRX/ZIP 导入。仅承诺常用 MV3。按 API 与设备公布兼容矩阵。
- onTrimMemory 按 LRU 回收非活跃扩展资源，保留必要持久状态。重度扩展并发达预算时提示。CI 在真实 Android ARM64 测试切 Profile、Popup、内容脚本、storage 与 worker 唤醒，桌面回归 Top 20 常用 MV3。

发布以真实签名构建物验收。Windows Authenticode、macOS 签名与公证、差分更新及灰度回退归 Phase 4，Android APK/AAB 签名归 Phase 5。Crashpad/性能事件排除原始 URL 和凭据。初始化阶段的临时 Git fixture 验证补丁顺序、可应用性和头文件行为，完整 GN/Ninja 与设备回归另有任务。
