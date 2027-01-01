# 平台支持

本页列出每个平台能用到什么程度。只有真正在该平台上测过的才算支持，在别的平台上通过不算数。

“引擎”包括文件管理、libtorrent 桥和下载后端，三者齐全才能下载。

| 平台 | 引擎 | HTTPS 跟踪器 | 保存密钥 |
|---|---|---|---|
| macOS（Apple 芯片） | 可用 | 已测 | 已测，存在钥匙串 |
| Linux arm64 | 可用，在容器和虚拟机里测 | 已测 | 已测，存在 Secret Service |
| Linux x86-64 | 可用，在持续集成里测 | 已测 | 已测，存在 Secret Service |
| Windows 11 x64 | 可用，仅限本地 NTFS | 直连已测，代理仅测过回环 | 真机已测，使用 DPAPI |
| Android arm64 | 已编译，模拟器上卷标识查询受阻，未验收 | 真机测过拒绝无效证书，没测过成功的公告 | 真机已测，没测整机重启和备份 |
| iOS | 已编译，未做真机验收 | 只在模拟器测过 | 只在模拟器测过 |

各平台的情况：[macOS 与 iOS](apple.md)、[Windows](windows.md)、[Android](android.md)。

## Linux

- 文件管理支持本地 ext4、XFS 和 Btrfs，要求内核能提供文件系统的唯一标识（UUID）。[容器重启](../guides/troubleshooting.md#停不下来放不开文件)时还可能用到磁盘序号（`diskseq`），它用来区分同一块磁盘的不同接入。
- 没有解锁的 Secret Service 时，来源不能加密，任务也就不能保存跟踪器。服务器和精简容器通常没有这项服务。
- 精简镜像即使没有系统根证书也能使用本地任务。HTTPS 公告需要可用的系统信任库，见[来源与凭据](../design/sources-and-credentials.md#向跟踪器发一次请求)。
- 模拟广域网测试只能在 Linux 上运行，见[性能测试](../guides/performance-testing.md)。

## 进程退出证明

后端和宿主在同一进程时，受管配置可以用[进程寿命锁和持有者记录](../design/crash-recovery.md#旧写者和宿主一起消失时)核实旧写者是否已退出。所有平台都要求同一时刻只有一台电脑挂载原卷，卷离开后旧句柄永久不能再写。`ProcessLock::is_supported()` 只说明代码已在该目标启用。每次恢复还要核实原卷、文件和写者。

| 平台 | 代码状态 | 实测范围 |
|---|---|---|
| macOS arm64 | 已启用 | APFS 和日志式 HFS+，包括[重新挂载](../../.agent/evidence/engine-exit-proof.md) |
| Linux arm64 | 已启用 | Docker 中的 Btrfs，含[强行结束后换容器](../../.agent/evidence/linux-exit-proof.md)，未实测换盘 |
| Linux x64（x86-64） | 已启用 | XFS、ext4 和单设备 Btrfs 上的[回环设备重挂载和换容器恢复](../../.agent/evidence/linux-exit-proof.md#linux-x64-ci)，含 Btrfs 可写快照。未实测物理拔盘和多设备 Btrfs |
| Windows 11 x64 | 已启用 | 本地 NTFS 的[进程查询、锁交接和句柄继承](../../.agent/evidence/windows-exit-proof.md)，[重新挂载检查](windows.md#重新挂载检查)单独运行 |
| 其他平台 | 未启用 | 不能靠这把锁证明退出 |

## 开放一项能力之前

在 macOS、iOS、Android 和 Windows 上，**宿主必须禁止同时使用强制代理和 HTTPS 跟踪器**。系统校验证书时可能绕过代理联网，暴露用户的 IP 地址。

宿主应在相应验证通过后再开放下列组合。

| 组合 | 平台 | 原因 |
|---|---|---|
| 强制代理，同时使用 HTTPS 跟踪器 | macOS、iOS、Android、Windows | 需要在[受控网关上核对整机出站](../plans/mobile-and-desktop-checks.md#代理与证书检查)。[Windows 回环测试](windows.md#跟踪器与凭据)无法覆盖所有系统服务 |
| 本地发现 | iOS、Android | 需要系统授权，没有真机结果 |
| 监听端口 | 使用防火墙的桌面 | 没有观察过首次监听的系统提示，绑定成功不代表外面连得进来 |
| 宿主与后端同时死亡后自动接管未封存的任务 | 未验证[进程退出证明](#进程退出证明)的平台，或后端在另一进程时 | 宿主须另行核实旧写者已退出。证据不足时保留占用 |

验收步骤在[各平台待验收项目](../plans/mobile-and-desktop-checks.md)。

## 重新检查一个平台

用下面的命令编译网络接口、跟踪器和凭据三个包。加上 `--exercise` 后还会运行相应平台的测试。

```sh
./tools/check.sh platform <目标>
```

- `aarch64-apple-darwin`、`aarch64-apple-ios-sim`、`x86_64-unknown-linux-gnu` 和 `x86_64-pc-windows-msvc` 可加 `--exercise` 检查系统密钥和证书。[Windows 命令](windows.md#重新检查)使用 Python。
- `aarch64-apple-ios` 只支持编译。测试请用模拟器目标。
- `aarch64-linux-android` 可在本地编译。只有在 GitHub 托管的 Linux 运行器上才能加 `--exercise` 检查模拟器密钥库。

这项检查不包括下载引擎，桌面引擎用 `./tools/check.sh native` 检查。

移动引擎使用同一套锁定的[原生依赖](../../native/ito-lt-sys/sources.lock)。先为 Rust 安装相应目标。Android 设置 `ANDROID_NDK_HOME` 指向 NDK r27c，iOS 使用 Xcode。下面的命令只生成本地检查产物。

```sh
./tools/check.sh mobile aarch64-linux-android
./tools/check.sh mobile aarch64-apple-ios
./tools/check.sh mobile aarch64-apple-ios-sim
```

使用私有目录，应用负责保护父目录以上的路径。进入后台前关停，重新打开后再次确认当前网络。移动端没有进程退出证明。编译成功不代表可以在手机上下载。
