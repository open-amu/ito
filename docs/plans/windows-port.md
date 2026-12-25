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
- [ ] 实现 Windows 的受管文件，两个平台通过同一组测试。
- [ ] 补齐 SQLite 的目录权限、链接检查和落盘。
- [ ] 完成 libtorrent 桥的 MSVC 构建和构建核对。
- [ ] 完成网络接口核对、多播接口限制和端口独占。
- [ ] 代理模式下的证书检查改为只用本机缓存。
- [ ] 测试工程在 Windows 上全部通过，补齐 Windows 专用测试。
- [ ] 持续集成新增 Windows 原生通道。
- [ ] 真机验收，加入参考设备并测量基线。

改动文件读写路径的 PR，要在同一台 macOS 机器上与改动前交错比较。

## 完成标准

Windows 与 Linux、macOS 运行同一组测试并全部通过，真机验收每一项都有结论。没有实测的能力在 Windows 上保持关闭。

## 当前状态

核心包、SQLite 和目录刷新已有 Windows 检查。受管文件的实现仍需等待 ReFS 实测。

| 部分 | 现状 |
|---|---|
| 跟踪器 TLS、凭据保存 | 已在 Windows 11 真机通过，见[平台支持](../platforms/windows.md) |
| 核心各包和 SQLite | 五包在 Windows 11 x64 本机通过，SQLite 的平台专用保证仍待实现 |
| `ito-winfs-sys` | 已有[目录刷新测试](../../adapters/ito-winfs-sys/src/directory/tests.rs)，[复测方法](../platforms/windows.md#重新检查)按文件系统分别验收 |
| `ito-fs`、`ito-volume-sys` | 已拆出 Unix 后端。Linux 已验证新旧版本互读，macOS 已做 arm64 交叉编译检查，真机对照待验。Windows 后端尚未启用 |
| libtorrent 桥 | [构建脚本](../../native/ito-lt-sys/build.rs)拒绝其他系统，编译参数只有 GCC 和 Clang 写法 |
| 本地发现 | [套接字代码](../../drivers/ito-libtorrent/src/backend/local/sockets.rs)有 Windows 分支，还不能限定网络接口 |
| 构建核对工具 | 只认识 Linux 和 macOS 的程序格式 |
| 文件名检查 | [已拒绝](../../crates/ito-ports/src/files/manifest.rs) `CON`、`COM1` 等保留名，缺 `COM0` 和 `LPT0` |
