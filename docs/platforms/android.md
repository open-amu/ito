# Android

本页说明 Ito 在 Android 上的现状和接入要求。目前只有跟踪器和凭据两个包可用，下载引擎可为 arm64 编译，尚未通过真机验收。

引擎检查使用 API 24，动态引用系统 C 库，检查加载段至少按 16 KiB 对齐。Android 16 模拟器上，应用能加载引擎，但查询保存目录的卷标识被拒。此时即使数据库已经创建，也不能取得受管配置。详见[移动端存储](../../.agent/decisions/mobile-storage.md)。

**对应代码**　[ito-credentials/android.rs](../../adapters/ito-credentials/src/android.rs)、[SourceKeyStore.java](../../adapters/ito-credentials/android/io/github/openamu/ito/SourceKeyStore.java)、[ito-tracker/tls.rs](../../adapters/ito-tracker/src/tls.rs)

## 已经验证

2026-12-22，在一台 Android 16（API 36，arm64，4 KiB 内存页）手机和一个 Android TV 模拟器上：

| 项目 | 结果 |
|---|---|
| 保存密钥 | 写入、强制停止后重开、更换密钥、覆盖升级、锁屏和解锁后读取都通过 |
| 两个进程同时写 | 只有一个成功，不会互相覆盖 |
| Rust 与 Java 互相调用 | 在应用的工作线程里通过 |
| HTTPS 证书 | 公开网站的证书链通过，域名不符被拒绝。遇到不受信任的跟踪器，没有发出任何公告内容 |
| Wi-Fi 多播锁 | 可以取得，切换界面时释放 |

所有锁屏测试都在本次开机已经解锁过之后进行。

## 接入要求

- 用 NDK 27.2 编译，最低 API 24。
- 把 [SourceKeyStore.java](../../adapters/ito-credentials/android/io/github/openamu/ito/SourceKeyStore.java) 打进应用，并带上[混淆规则](../../adapters/ito-credentials/android/consumer-rules.pro)。密钥保存在应用自己的、不参与备份的目录里。
- 受管入口用 `ProfileOptions::android_context(AndroidContext::new(env, &context)?)` 接收应用上下文。在应用的 JNI 线程构造，保留虚拟机至关停。未传上下文时，系统密钥库和 HTTPS 都不可用，显式传入的密钥库优先。该入口仍需真机验收。
- 自行装配时，传给 `Client::with_profile_tls` 的是应用上下文提供的 `trust()`。需要 HTTPS 且证书校验器不可用，也没有其他公告成功时，发现状态为 `Discovery::Failed(DiscoveryIssue::Trust)`。
- 证书检查使用 `rustls-platform-verifier` 的 Android 组件，要保留它自带的清单和网络配置。漏掉时，正常的证书也可能被判为已吊销。
- 应用自己添加的根证书，Ito 不一定认可。
- 本地发现需要应用持有 `MulticastLock`。
- 不要为了测试允许全局明文流量。

## 还没有验证

重启后第一次解锁前的读取、系统备份与迁移、16 KiB 内存页的设备、正式发布包、一次成功的 HTTPS 公告、过期证书、代理与证书检查、本地发现的真实收发。

步骤见[各平台待验收项目](../plans/mobile-and-desktop-checks.md)。

## 重新检查

```sh
rustup target add aarch64-linux-android
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
./tools/check.sh platform aarch64-linux-android
```

加上 `--exercise` 会创建一个临时模拟器来测试密钥保存，用完删除。这一步只允许在 GitHub 的托管环境里运行，在本机会拒绝，避免碰到你的设备。
