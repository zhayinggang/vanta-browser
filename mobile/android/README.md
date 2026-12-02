# Android 宿主接入

调试应用支持 Android 10+、arm64-v8a。Gradle 直接使用 T-207 产出的 Kotlin 绑定和 SDK 库，路径为 `core-sdk/target/mobile/android`。应用同时打包 Android 版 JNA AAR 的 ARM64 原生库。构建需要 JDK 17 和 Android SDK 平台 36。

```sh
cd mobile/android
./gradlew testDebugUnitTest assembleDebug
```

调试 APK 位于 `app/build/outputs/apk/debug/app-debug.apk`。应用接收可信的 HTTPS 服务源，通过 SDK 登录、恢复会话及退出。凭据用 Android Keystore 密钥加密后写入应用私有的非备份目录。账号和环境分别绑定书签作用域，目录按服务源、账号和环境分开。代理凭据只传给单窗口的运行时配置。

书签栏和管理面板读取同一 SDK 投影。编辑提交 SDK 的持久队列，退出默认保留待传操作。前后台切换和网络变化通知 SDK，由 SDK 在前台恢复 WSS 和补拉。手动同步可从面板旁的「立即同步」触发。

Linux 构建机提供已应用补丁的 Android Chromium ARM64 产物后，将原生 Profile、代理及 BookmarkModel 桥接到 Kotlin 控制层。原生加载、系统 Keystore、Android 10+ 真机和定制桌面的书签联调在对应验收任务执行。
