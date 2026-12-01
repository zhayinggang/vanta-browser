# Android 宿主接入

目标 Android 10+、arm64-v8a，基于 Chromium for Android。当前目录提供可与生成代码一起编译的 `CoreHost.kt`。APK、Gradle 工程、设备 Keystore 和 JNI 服务接线在 T-501–504。

1. 在仓库根执行 `make bindings`。将 `core-sdk/target/bindings/uniffi/vanta_core/vanta_core.kt` 放入 Android 主 source set 的同包路径。绑定由当前 Cargo.lock 生成。本机已用 Kotlin 2.3.21、JNA 5.17.0、kotlinx-coroutines 1.10.2 编译宿主接口。APK 构建选用 JNA 对应版本的 Android AAR。
2. 为 Rust 工具链安装 `aarch64-linux-android`，设置 Android NDK。用 cargo-ndk 在 core-sdk 执行 `cargo ndk -t arm64-v8a -p 29 -o ../mobile/android/app/src/main/jniLibs build --release --locked --lib`，APK 内应有 lib/arm64-v8a/libvanta_core.so。
3. App 提供数据库私有绝对路径、HTTPS origin 和稳定 device_id。实现 CoreHost 的三个宿主接口，在协程中调用 connectCore。Keystore 管理不可导出的密钥，随机 IV 加密令牌，保存密文与标签。清凭据时删除密文。别名按账号和服务端区分。
4. onStart/onStop 调用 lifecycle().setAppForeground，ConnectivityManager 的变化送 notifyNetworkChanged。退出时 await shutdown 并释放 UniFFI 句柄。UI 回调切主线程，BookmarkModel 经 JNI 绑定活动 Profile 的代数。前台快捷书签条与管理面板共享 SDK 树。
5. 原生控制层负责切换每个 Profile 私有目录、网络配置与扩展运行时。TabModel 和 Popup 的线程、权限、销毁边界见 `docs/design/chromium-patch-guide.md`。常用 MV3 实机矩阵与 APK/AAB 验收见开发计划 Phase 5。
