# Windows 移植

让 Ito 在 Windows 上与 macOS、Linux 做到同样的事。支持范围于 2026-12-23 由维护者确认。

## 目标

- 主工作区和测试工程都能用 MSVC 编译，并通过同一组测试。
- 受管文件和 libtorrent 桥有 Windows 实现。
- 持续集成里有 Windows 原生通道。
- 通过真机验收。

| 项目 | 规定 |
|---|---|
| 系统 | 微软仍在服务期内的 Windows 11，先 x64 |
| 磁盘 | 先支持 NTFS 和 ReFS。其余磁盘随[磁盘支持](volume-support.md)交付，在此之前返回 `Unavailable` |
| C 运行库 | 动态运行库 `/MD`，随包分发 VC++ 运行库 |
| 路径长度 | 合计不超过 259 个字符，超出返回 `OutOfRange`，保证资源管理器和常见播放器能打开 |
| 根路径 | 只接受本地盘符的绝对路径，如 `C:\Downloads\Ito` 和 `\\?\C:\…`。`subst` 盘符、卷 GUID 路径、设备路径和相对路径返回 `Unauthorized` 或 `Unavailable` |
| 所选目录不私有 | `C:\` 或其他磁盘根目录下新建的文件夹默认允许其他用户修改。不改用户已有目录的权限，由 `ito-fs` 新增“创建并注册”入口，在所选位置新建受保护的子目录。用户配置文件夹里新建的空目录可直接注册 |
| 链接与同步目录 | 路径上任何一级是符号链接、联接点、挂载文件夹或 OneDrive 等云同步目录，一律拒绝 |
| 权限 | 引擎以普通用户运行。管理员进程创建的目录属于 Administrators 组，不能作为根 |
| 内存检查 | 地址检查在 Windows 运行。未定义行为检查只在 Linux 运行 |
| 签名 | 发布包做 Authenticode 签名，否则智能应用控制可能阻止启动 |

## 不做什么

- Windows 10 和 ARM64。
- 后台常驻程序和命名管道通信，三个桌面平台以后一起做。
- 打包给 JVM 使用的 DLL，以及 aria2 后端。
- 去掉文件身份核对的简化版本。

## 步骤

详细规定分四页：[打开、加锁与权限](windows-port/files-and-locks.md)、[身份、落盘与数据库](windows-port/identity-and-durability.md)、[原生构建与网络](windows-port/native-and-network.md)、[测试与真机验收](windows-port/tests-and-acceptance.md)。

- [x] 确认支持范围。
- [x] `ito-domain`、`ito-ports`、`ito-engine`、`ito-runtime`、`ito-sqlite` 在 Windows 上编译并通过测试，加入持续集成。
- [x] 新建 `ito-winfs-sys`，登记依赖并检查调用范围。
- [x] 在 NTFS 上验证普通用户可以刷新目录。
- [ ] 在 ReFS 上完成同一项验证。若刷新被拒绝，按[阻断条件](windows-port/identity-and-durability.md#读写与持久化)另选落盘方案并评审。
- [x] 把 `ito-fs` 拆成平台无关部分和 [Unix 后端](../../adapters/ito-fs/src/os/unix.rs)，保留 Unix v1 磁盘格式。
- [ ] 在同一台 macOS 真机核对拆分前后的行为，交错测量文件读写性能并保留样本与判定。
- [x] 在已验证的 NTFS 上实现 [Windows 受管文件](../../adapters/ito-fs/src/os/windows.rs)，与 Linux 运行同一组文件契约。ReFS 仍按上面的独立条件验收。
- [x] 在本地 NTFS 上补齐 [SQLite 的目录权限、链接检查和落盘](windows-port/identity-and-durability.md#sqlite)。
- [x] 完成 [libtorrent 桥的 MSVC 构建和构建核对](windows-port/native-and-network.md#原生桥)，见[本机验证记录](../../.agent/evidence/platforms.md#windows-native-bridge)。
- [x] 完成[网络接口核对、多播接口限制、端口独占和套接字继承隔离](windows-port/native-and-network.md#驱动网络)。[本机验证](../../.agent/evidence/windows-network.md)与真机验收分别记录。
- [x] 代理模式下的[证书检查](windows-port/native-and-network.md#代理与证书吊销)只用本机缓存。已完成[回环验证](../../.agent/evidence/windows-proxy-tls.md)，受控网关验收另列。
- [x] Windows 核心和原生测试工程通过，补齐[专用测试及逐项回执](windows-port/tests-and-acceptance.md#测试)。[本地记录](../../.agent/evidence/windows-contracts.md)单列已实测范围。
- [ ] 取得管理员 CI 的目录和文件符号链接、短名碰撞回执。真实卷挂载文件夹、云同步占位目录和映射网络盘需各自的外部夹具。
- [x] [工作流](../../.github/workflows/ci.yml)新增 Windows 原生发布版、地址检查和分项门禁，见[本地核对](../../.agent/evidence/windows-ci.md)。
- [ ] 取得两个原生作业的托管运行结果，并按[耗时预算](windows-port/tests-and-acceptance.md#ci)比较同一 PR 的 Windows 和 macOS 作业。
- [x] [记录 Windows 候选设备](../../.agent/evidence/windows-host.md)，完成本机可执行的分项核对与[性能诊断](../reference/performance.md#windows-候选机诊断)。
- [ ] 完成[完整宿主和补充验收](windows-port/tests-and-acceptance.md#完整宿主验收)，包括最终发布包、干净桌面、隔离局域网和受保护目录实测。
- [ ] 全部验收通过后，将 Windows 加入参考设备并测量正式基线。

改动文件读写路径的 PR，要在同一台 macOS 机器上与改动前交错比较。

## 完成标准

Windows 与 Linux、macOS 运行同一组测试并全部通过，真机验收每一项都有结论。没有实测的能力在 Windows 上保持关闭。

## 当前状态

Windows 默认工作区、非原生测试工程和原生桥共用[检查入口](../../tools/check.py)。受管文件只开放本地 NTFS。ReFS 的普通用户目录刷新、文件与目录命名流均待实测。macOS 真机性能对照和真实断电验证仍待验。

| 部分 | 现状 |
|---|---|
| 跟踪器 TLS、凭据保存 | [直连、代理回环和密钥测试](../platforms/windows.md#跟踪器与凭据)通过。强制代理与 HTTPS 同时使用仍须核对整机出站 |
| 核心各包和 SQLite | 五包在 Windows 11 x64 本机通过。[SQLite](../platforms/windows.md#sqlite) 在 Defender 实时保护开启时通过日志、备份和强杀重开测试 |
| `ito-winfs-sys` | 已实现相对句柄打开、私有权限、身份、命名流、字节锁与刷新。[复测方法](../platforms/windows.md#重新检查)按文件系统分别验收 |
| `ito-fs`、`ito-volume-sys` | [Windows 后端](../../adapters/ito-fs/src/os/windows.rs)只接纳本地 NTFS。[共享契约](../../tests/platform/roots.rs)和[平台测试](../../tests/platform/windows.rs)覆盖登记、读写、锁及记录。Linux 已验证新旧版本互读 |
| libtorrent 桥 | [构建脚本](../../native/ito-lt-sys/build.rs)支持本机 x64 MSVC 和 Ninja，使用动态发布版 C 运行库。[原生检查](../platforms/windows.md#原生桥)在本地运行 |
| 驱动网络 | [接口核对与本地发现](../platforms/windows.md#网络接口和端口)已限定授权接口。双网卡收包和最终发布包的跨用户端口独占待验 |
| 构建核对工具 | 已能核对 [MSVC 编译参数](../../tools/native/msvc.py)、[COFF 归档](../../tools/native/coff.py)和 [PE 程序](../../tools/native/pe.py)的依赖与函数来源 |
| 文件名检查 | [新目标](../../adapters/ito-fs/src/manifest.rs)已拒绝 `COM0` 和 `LPT0`，[既有回执](../../tests/contracts/files/legacy.rs)仍可重放 |
