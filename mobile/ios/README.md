# iOS 宿主接入

目标 iOS 16+，Swift + WKWebView。当前目录提供依赖真实 UniFFI 类型的 CoreHost 接口。Xcode 工程、上架流程与可选云端串流在 Phase 6。

1. 在仓库根运行 `make bindings`。原生库按 `aarch64-apple-ios`（设备）、`aarch64-apple-ios-sim` 和 `x86_64-apple-ios`（模拟器）分别运行 `cargo build --release --locked --lib --target <triple>`。只合并同一模拟器平台的切片。
2. 将生成的 vanta_coreFFI.h 与 vanta_coreFFI.modulemap（分发为 module.modulemap）放入 Headers。用 `xcodebuild -create-xcframework` 分别传设备和模拟器的 -library/-headers，生成原生 XCFramework。Swift 包装 target 命名为 VantaCore，编入生成的 vanta_core.swift 并链接 XCFramework。宿主 import VantaCore 后调用 connectCore。
3. 使用 Application Support 私有 SQLite 路径。Keychain 以应用自己的 service/account 保存刷新凭据，按设备可用策略保护。scene 前后台切换调用 lifecycle() 的 setAppForeground，网络变化调用 notifyNetworkChanged，退出时 await shutdown。回调派发 MainActor 后应用树与状态。书签数据和 Outbox 与桌面/Android 共用协议。
4. iOS 17+ 按环境 UUID 创建标识化持久 WKWebsiteDataStore，并按支持情况配置 proxyConfigurations。iOS 16 使用每环境独立 nonPersistent store。UI 标示临时容器及系统版本的代理限制，禁止回落到共享默认持久存储。对持久隔离或环境代理有硬要求时选择支持的系统或可选远程模式。[WebKit 容器接口](https://developer.apple.com/documentation/webkit/wkwebsitedatastore/init%28foridentifier%3A%29)
5. 本地轻享模式运行 WebKit，原生书签栏展示两根目录。云端 Chromium/WebRTC 为可选会话适配器，Chrome 扩展在远端执行。地区性替代引擎评估和商店审核在对应发布任务处理。
