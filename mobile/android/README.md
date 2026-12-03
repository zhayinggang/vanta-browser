# Android 宿主接入

调试应用支持 Android 10+、arm64-v8a。Gradle 直接使用 T-207 产出的 Kotlin 绑定和 SDK 库，路径为 `core-sdk/target/mobile/android`。应用同时打包 Android 版 JNA AAR 的 ARM64 原生库。构建需要 JDK 17 和 Android SDK 平台 36。

```sh
cd mobile/android
./gradlew testDebugUnitTest assembleDebug
```

连接并授权 Android 10+ ARM64 真机后，执行 `./gradlew assembleDebug connectedDebugAndroidTest`。仪器用例覆盖真实 Rust SDK 和系统 Keystore、双书签根的持久离线队列，以及宿主目录、代理配置和过期切换的隔离。Gradle 报告位于 `app/build/reports/androidTests/connected/debug/index.html`。

调试 APK 位于 `app/build/outputs/apk/debug/app-debug.apk`。应用接收可信的 HTTPS 服务源，通过 SDK 登录、恢复会话及退出。凭据用 Android Keystore 密钥加密后写入应用私有的非备份目录。账号和环境分别绑定书签作用域，目录按服务源、账号和环境分开。代理凭据只传给单窗口的运行时配置。

书签栏和管理面板读取同一 SDK 投影。编辑提交 SDK 的持久队列，退出默认保留待传操作。前后台切换和网络变化通知 SDK，由 SDK 在前台恢复 WSS 和补拉。手动同步可从面板旁的「立即同步」触发。

Kotlin 宿主和定制 Chromium 使用同一受信签名。宿主向显式 ContentProvider 发送环境和代理配置，双方核对签名、包名和签名级权限。Chrome 在自身私有目录用 Android Keystore AES-GCM 保存当前切换请求，依照启动代数冷切换原生 Profile、缓存和 Tab 状态目录。HTTP(S) Basic 代理凭据仅用于匹配当前作用域和代理地址的原生代理挑战。应用启动 Intent 只负责打开 Chromium。原生 BookmarkModel 接入由移动书签任务继续。

Android 的 `chrome://extensions` 在开发者模式下提供本地包入口。文件选择器以临时读取权限交接本地包。CRX 使用 Chromium 的签名校验和原生确认流程。ZIP 在当前 Profile 的私有目录沙箱解包并等待原生确认，解压目录经系统目录选择器授权后加载。

Android 真机回归入口为 `python3 mobile/android/tests/extensions.py --suite install`。使用独立包名的真机验收构建时，宿主与 Chromium 需使用同一受信签名，并预装宿主仪器测试包。用 `--package org.chromium.chrome.vantaaccept --apk <APK> --verify-profile-isolation` 通过受保护通道切换 A→B→A，检查扩展注册、启用状态及 Worker 存储。

## Release 签名与覆盖升级

向构建进程注入 `VANTA_ANDROID_RELEASE_KEYSTORE`（keystore 路径）、`VANTA_ANDROID_RELEASE_KEY_ALIAS`、`VANTA_ANDROID_RELEASE_STORE_PASSWORD` 和 `VANTA_ANDROID_RELEASE_KEY_PASSWORD`。由发布环境的密钥库或 CI 凭据管理提供这些值。keystore 使用仓库外路径或已忽略的 `.signing/` 目录。缺少任一变量时 Release 构建失败。

从 `mobile/android` 运行 `./gradlew assembleRelease bundleRelease` 生成 `app/build/outputs/apk/release/app-release.apk` 和 `app/build/outputs/bundle/release/app-release.aab`。用 `VANTA_ANDROID_VERSION_CODE` 传入高于已发布版本的整数版本号。正式发布沿用已登记的签名证书，部署需要同签交接时，宿主 APK 和定制 Chromium 必须使用同一受信签名。

真机验收用同一临时发布密钥和递增 `VANTA_ANDROID_VERSION_CODE` 构建两次。两轮均使用 `-PvantaUpgradeAcceptance=true assembleRelease bundleRelease` 生成独立应用 ID `io.vanta.browser.upgrade` 的非调试 Release 包。分别保存两轮 APK 和 AAB，新版本同时运行 `assembleReleaseAndroidTest` 生成同签仪器包。验收使用本机 Go、Docker 中的 PostgreSQL 16 与 Redis 7，以及 Node、OpenSSL、Android SDK build-tools、JDK 和 [bundletool](https://github.com/google/bundletool/releases)。

在仓库根目录运行以下命令。

```sh
python3 mobile/android/tests/upgrade.py \
  --old-apk <旧APK> --old-aab <旧AAB> \
  --new-apk <新APK> --new-aab <新AAB> \
  --test-apk <同签仪器APK> --bundletool <bundletool-all.jar>
```

脚本使用空闲的验收包名。设备弹出系统安装确认时，核对当前验收包后确认安装。验证后脚本卸载验收包并移除本次 ADB 转发。`--verify-only` 可单独检查产物的签名、版本和 ARM64 切片。演练完成后删除临时签名材料和演练产物，正式发布时用受管生产密钥重新构建和校验。
