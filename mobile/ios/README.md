# iOS 宿主接入

应用支持 iOS 16+。打开 `Vanta.xcodeproj` 并选择共享的 `Vanta` scheme。工程直接编译 `core-sdk/target/mobile/ios/vanta_core.swift`，并链接同一份 T-207 产物中的 `VantaCore.xcframework`。当前产物提供 arm64 真机和 Apple Silicon 模拟器切片。

产物缺失时，在仓库根目录使用已配置的 Xcode、Android NDK 和 Rust 移动目标重新打包。

```sh
sh core-sdk/scripts/package-mobile.sh
```

在 `mobile/ios` 下执行模拟器测试。若本机未安装 iPhone 16，先用 `xcrun simctl list devices available` 查询并替换目标名称。

```sh
xcodebuild test -scheme Vanta -destination 'platform=iOS Simulator,name=iPhone 16'
```

可用以下命令检查真机 arm64 切片的构建和链接。安装到真机需要在 Xcode 中选择开发团队并完成签名配置。

```sh
xcodebuild build -scheme Vanta -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO
```

首次连接时输入可信的 HTTPS API 源地址。成功打开 SDK 后保存源地址。应用的私有 SQLite 目录保存书签投影和 Outbox，认证凭据交由系统 Keychain。前后台切换及网络变更由宿主传给 SDK，恢复和吊销事件更新主线程上的会话状态。

iOS 17+ 按 API 源、账号和环境区分命名持久 WebKit 数据存储，并为对应环境应用代理配置。iOS 16 会明确提示临时隔离，每个环境使用独立的非持久存储，要求代理的环境需要 iOS 17+。[WebKit 容器接口](https://developer.apple.com/documentation/webkit/wkwebsitedatastore/init%28foridentifier%3A%29)

## 定制 Chromium 双端联调

从仓库根目录运行。需要已构建的 arm64 定制 Chromium 和桌面 Daemon、已启动的 Docker（本地镜像 `postgres:16-alpine`、`redis:7-alpine`）、Go、Node.js 及可用的 iOS 模拟器。

```sh
python3 -B mobile/ios/tests/bookmark_desktop.py \
  --destination 'platform=iOS Simulator,name=iPhone 17'
```

脚本默认导入 5,000 个节点，使用一次性账号、数据库、TLS 证书和浏览器 Profile 运行完整 `Vanta` 测试，并比较服务端、iOS 和 Chromium 的书签树及持久化水位。可用 `--browser` 和 `--daemon` 指定现成可执行文件。

## iOS 发行预检

从仓库根目录运行无签名归档检查。

```sh
sh mobile/ios/release/verify.sh
```

安装 Apple Distribution 证书及私钥和匹配的 App Store Provisioning Profile 后，设置 `VANTA_DEVELOPMENT_TEAM`、`VANTA_PROVISIONING_PROFILE`，用 `--signed` 校验签名并导出本地 IPA。已配置 App Store Connect 应用记录后，再提供 `VANTA_ASC_KEY_ID`、`VANTA_ASC_ISSUER_ID` 和 `VANTA_ASC_KEY_PATH`，用 `--testflight` 执行远端构建验证。远端预检使用 `altool --validate-app`。
