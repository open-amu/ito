# 平台支持

本页列出每个平台能用到什么程度。只有真正在该平台上测过的才算支持，在别的平台上通过不算数。

“引擎”包括文件管理、libtorrent 桥和下载后端，三者齐全才能下载。

| 平台 | 引擎 | HTTPS 跟踪器 | 保存密钥 |
|---|---|---|---|
| macOS（Apple 芯片） | 可用 | 已测 | 已测，存在钥匙串 |
| Linux arm64 | 可用，在容器和虚拟机里测 | 已测 | 已测，存在 Secret Service |
| Linux x86-64 | 可用，在持续集成里测 | 已测 | 已测，存在 Secret Service |
| Windows 11 x64 | 本地 NTFS 和原生桥已测，宿主待验 | 直连和代理回环已测 | 真机已测，使用 DPAPI |
| Android arm64 | 没有验收 | 真机测过拒绝无效证书，没测过成功的公告 | 真机已测，没测整机重启和备份 |
| iOS | 没有验收 | 只在模拟器测过 | 只在模拟器测过 |

各平台的情况：[macOS 与 iOS](apple.md)、[Windows](windows.md)、[Android](android.md)。

## Linux

- 文件管理支持 ext4、XFS 和 Btrfs，要求内核提供磁盘的唯一编号，内核较旧时会拒绝。
- 没有解锁的 Secret Service 时，来源不能加密，任务也就不能保存跟踪器。服务器和精简容器通常没有这项服务。
- 模拟广域网测试只能在 Linux 上运行，见[性能测试](../guides/performance-testing.md)。

## 开放一项能力之前

下面的组合还缺证据，宿主不应该打开：

| 组合 | 平台 | 原因 |
|---|---|---|
| 强制代理，同时使用 HTTPS 跟踪器 | macOS、iOS、Android | 系统检查证书时可能绕过代理直接联网 |
| 强制代理，同时使用 HTTPS 跟踪器 | Windows | [只查本机缓存](windows.md#跟踪器与凭据)已通过回环测试，仍须核对[受控网关上的整机出站](../plans/windows-port/tests-and-acceptance.md#完整宿主验收) |
| 本地发现 | iOS、Android | 需要系统授权，没有真机结果 |
| 监听端口 | 使用防火墙的桌面 | 没有观察过首次监听的系统提示，绑定成功不代表外面连得进来 |
| 进程和后端同时死亡后的自动恢复 | 全部 | 需要宿主自己证明旧进程已退出，见[崩溃恢复](../design/crash-recovery.md) |

验收步骤在[各平台待验收项目](../plans/mobile-and-desktop-checks.md)。

## 重新检查一个平台

下面的命令编译跟踪器和凭据两个包，并运行系统密钥和证书测试：

```sh
./tools/check.sh platform <目标> --exercise
```

目标可以是 `aarch64-apple-darwin`、`aarch64-apple-ios`、`aarch64-apple-ios-sim`、`x86_64-unknown-linux-gnu`、`x86_64-pc-windows-msvc` 或 `aarch64-linux-android`。去掉 `--exercise` 就只编译。Android 的这项测试只能在持续集成里运行。这项检查不包括下载引擎，引擎用 `./tools/check.sh native` 检查。
