# macOS 与 iOS

本页说明在苹果系统上使用 Ito 的要求和已知限制。

**对应代码**　[ito-volume-sys/darwin.rs](../../adapters/ito-volume-sys/src/darwin.rs)、[ito-credentials](../../adapters/ito-credentials/src/lib.rs)

## macOS

- 文件管理支持 APFS（包括区分大小写的格式）和日志式 HFS+，并在这些格式上测试过。exFAT 和 FAT32 会被拒绝。
- 外置磁盘如果设置了“忽略此宗卷的所有权”，也会被拒绝。
- 密钥保存在宿主指定的钥匙串。钥匙串锁定时返回 `KeyUnavailable`。
- 使用 macOS 自带的写回请求来保持下载速度平稳，见[文件归属](../design/file-ownership.md)。
- 性能参考数据都来自一台 M5 Pro，见[性能数据](../reference/performance.md)。

还没有验证的：

- 首次监听时防火墙的提示，以及允许和拒绝之后的真实连接情况。
- 使用代理时，系统检查 HTTPS 证书会不会绕过代理。

## iOS

跟踪器和凭据两个包可以为真机编译，密钥保存、换密钥、拒绝不受信任的服务器在模拟器上通过。引擎已为 arm64 真机和模拟器分别编译，最低目标为 iOS 15。两种产物不能混用。静态链接还需要 C++ 运行库、Security 和 SystemConfiguration。在模拟器目标后加 `--exercise` 可在新建的模拟器上运行[关停和重开检查](../../.agent/evidence/bindings.md)。应用私有目录的身份、锁和挂起行为仍需真机验收。

- 密钥存在应用自己的数据保护钥匙串，设备解锁时可以读取。锁屏时的行为和强制重启后的情况需要真机验证。
- 本地发现需要苹果批准的多播权限 `com.apple.developer.networking.multicast`，系统还会弹出本地网络授权。
- macOS 上的写回请求没有在 iOS 上启用。
- 模拟器和 macOS 的结果都不能代替真机。

待做的步骤见[各平台待验收项目](../plans/mobile-and-desktop-checks.md)。
