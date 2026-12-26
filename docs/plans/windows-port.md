# Windows 移植

让 Ito 在 Windows 上与 macOS、Linux 做到同样的事。支持范围和验收条件以[维护者 2026-12-26 的决定](../../.agent/decisions/windows-scope.md#merge-and-acceptance)为准。

## 目标

- 主工作区和测试工程都能用 MSVC 编译，并通过同一组测试。
- 受管文件和 libtorrent 桥有 Windows 实现。
- 持续集成里有 Windows 原生通道。
- 通过真机验收。

| 项目 | 规定 |
|---|---|
| 系统 | 微软仍在服务期内的 Windows 11，先 x64 |
| 磁盘 | 只支持本地 NTFS。ReFS 暂不支持，继续返回 `Unavailable`。其他卷见[磁盘支持](volume-support.md) |
| C 运行库 | 动态运行库 `/MD`，随包分发 VC++ 运行库 |
| 路径长度 | 受管文件路径合计不超过 259 个 UTF-16 代码单元，超出返回 `OutOfRange`。[SQLite 配置路径](../platforms/windows.md#sqlite)另为升级备份和锁文件预留空间 |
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
- [x] 把 `ito-fs` 拆成平台无关部分和 [Unix 后端](../../adapters/ito-fs/src/os/unix.rs)，保留 Unix v1 磁盘格式。
- [x] 在同一台 macOS arm64 真机上[交错比较整组改动前后](https://github.com/open-amu/ito/pull/54#issuecomment-8081372989)的文件读写。`35efc8d` 与 `4f91b74` 共测 16 对，普通文件和受管文件的 16 KiB 缓冲追加与读取均未超过 10% 的退步阈值。结果不涵盖下载、播放或冷缓存。
- [x] 在已验证的 NTFS 上实现 [Windows 受管文件](../../adapters/ito-fs/src/os/windows.rs)，与 Linux 运行同一组文件契约。
- [x] 在本地 NTFS 上补齐 [SQLite 的目录权限、链接检查和落盘](windows-port/identity-and-durability.md#sqlite)。
- [x] 完成 [libtorrent 桥的 MSVC 构建和构建核对](windows-port/native-and-network.md#原生桥)，见[本机验证记录](../../.agent/evidence/platforms.md#windows-native-bridge)。
- [x] 完成[网络接口核对、多播接口限制、端口独占和套接字继承隔离](windows-port/native-and-network.md#驱动网络)。[本机验证](../../.agent/evidence/windows-network.md)与真机验收分别记录。
- [x] 代理模式下的[证书检查](windows-port/native-and-network.md#代理与证书吊销)只用本机缓存。已完成[回环验证](../../.agent/evidence/windows-proxy-tls.md)，受控网关验收另列。
- [x] Windows 核心和原生测试工程通过，补齐[专用测试及逐项回执](windows-port/tests-and-acceptance.md#测试)。
- [x] 取得管理员 CI 的[目录和文件符号链接、短名碰撞回执](../../.agent/evidence/windows-contracts.md#hosted-file-receipts)。
- [ ] 在真实的卷挂载文件夹、云同步占位目录和映射网络盘上分别取得[只读检查回执](../platforms/windows.md#文件测试)。
- [x] [工作流](../../.github/workflows/ci.yml)新增 Windows 原生发布版、地址检查和分项门禁。
- [x] 合并前手动运行一次完整 CI，Windows 发布版和地址检查、macOS 和 iOS 均通过。[托管结果与耗时](../../.agent/evidence/windows-ci.md#hosted-results)单列手动运行数据。草稿 PR 跳过了 macOS，无法据此判定[同一 PR 的耗时预算](windows-port/tests-and-acceptance.md#ci)。
- [x] [记录 Windows 候选设备](../../.agent/evidence/windows-host.md)，完成本机可执行的分项核对与[性能诊断](../reference/performance.md#windows-候选机诊断)。
- [x] 移植[内存争用、普通吞吐与播放诊断](../guides/performance-testing.md#同一提交的网络对照)。
- [x] 取消 Windows 每校验一片就同步刷新整组文件的行为，保留检查点和暂停刷新。重跑[三项诊断](../../.agent/evidence/windows-benchmarks.md)，16 KiB 分片开启上传时已在下载结束前发出数据。
- [ ] 在持续慢写入时验证等待中的上传是否仍会被后续写入和校验长期推迟。保持实际上传字节的断言，另行评审队列策略。
- [x] [下载 4 GiB，期间保存检查点并播放](../../.agent/evidence/windows-checkpoints.md)。下载持续 76.77 秒，末次进度查询的等待几乎全部与完成刷新重叠。旧样本缺少刷新时间戳。
- [x] 用相同的引擎代码补齐 Mac 的三项网络诊断，[按分片大小和负载逐组对照](../../.agent/evidence/mac-windows-ratios.md)。
- [x] 统一启动额度后在 Windows 重跑 [`network throughput`](../../.agent/evidence/windows-benchmarks.md#transfer)。两档各三对下载倍数都低于 0.85，先处理检查点卡顿。
- [x] [对照三种刷盘方式](../../.agent/evidence/windows-writeback.md)。高速档后台刷盘时写入等待超过 50 毫秒，写入线程分批刷盘时超过 100 毫秒。保留现有实现。
- [x] 检查点实验后，[按块统计受管读写的 Windows API 调用次数和耗时](../../.agent/evidence/windows-block-costs.md)。1 MiB 分片另测的完整审计中，重新打开下载文件并核对私有权限最耗时。
- [ ] `fix/fs-windows-sparse-files` 在新建受管文件的 3 GiB 处写 16 KiB。普通文件和创建后立即设 `FSCTL_SET_SPARSE` 的文件各测三次，交替先后，分别记录写入、下一次刷盘和实际分配量。普通文件写入超过 50 毫秒或分配量接近 3 GiB（达到 95%）才改。否则保留现状，另查首次查询等待 499 毫秒的原因。
  - 只给新建下载文件和边界文件在首次写入前设标志。数据库、锁和标记文件不变。卷拒绝时明确失败或按[卷支持计划](volume-support/levels.md)预分配。验证在大偏移处写入占用少、空洞读零且不算已校验、磁盘满错误正确。改后重跑 `network throughput` 和 `network throughput --checkpoints`。
- [ ] `fix/fs-windows-audit-open` 每写入 2 MiB，用现有权限和仅申请 `READ_CONTROL | FILE_READ_ATTRIBUTES` 的权限各重新打开一次，交替先后，每种至少 32 次。保持 Defender 设置不变。仅当每轮打开耗时的中位数都至少减半时，才从临时核对句柄移除数据读取权限。
  - 所有者、权限、身份、链接数、戳记核对及频率不变。验证替换、硬链接和共享冲突仍被拒绝，新句柄能打开戳记流。改后重跑 `network throughput`。
- [ ] `fix/fs-windows-checkpoint-stall-2` 按稀疏文件实验的结论创建文件，按固定的打乱顺序写入分片。沿用[两轮反序、每组 70 秒和检查点计时](../guides/performance-testing.md#windows-提前刷盘对照)，在 50 和 150 MiB/s 下只比较现状 A 和独立句柄后台刷盘 B。
  - 只有每组 B 的检查点都短于 50 毫秒、所有读写等待都不超过 50 毫秒才采用。若同轮同档 A 在刷新之外的最长单次写入超过 50 毫秒，仅将 B 的读写等待上限改为该值的 1.25 倍。这是实验判据，真实播放目标仍为 50 毫秒。
  - 检查点、暂停、释放和关闭仍由属主刷盘并核对。后台句柄核对身份，最多一项刷新在途。切换选区、释放或关闭前等待线程退出并关闭句柄。提前刷盘失败返回 `OutcomeUnknown`。采用 B 时测试失败和并发关闭、切换选区，再复测下载中的播放。
- [ ] 若权限对照仍无法解释每块读写的开销，再用内核事件核对系统调用次数和耗时。
- [ ] 完成[完整宿主和补充验收](windows-port/tests-and-acceptance.md#完整宿主验收)，包括最终发布包、干净桌面、隔离局域网和受保护目录实测。
- [ ] 完成[正式验收](#完成标准)后，将 Windows 加入参考设备。完成性能优化后再测正式基线。

改动文件读写路径时，在同一台 macOS 机器上与改动前交错比较。Windows 与 Mac 之间只比较各自机器上测得的倍数，绝对速度不作横向比较。

## 完成标准

Windows、Linux 和 macOS 的共用测试和各自的平台测试全部通过。验收清单中每一项都有结论，或已登记暂缓并写明限制。

以下五项暂缓，不阻碍合并。五项处理完毕且[完整宿主和补充验收](windows-port/tests-and-acceptance.md#完整宿主验收)通过前，不宣称 Windows 已正式验收，不加入参考设备，也不测正式基线。

- ReFS 暂不支持，注册返回 `Unavailable`。
- 真实断电归入[发布计划的“真实断电”](release.md#步骤)。目前只确认强制结束进程后可以恢复。
- [代理网关整机出站](windows-port/tests-and-acceptance.md#验收项)验证前，宿主不得同时开放强制代理和 HTTPS 跟踪器。
- [端口独占](windows-port/tests-and-acceptance.md#验收项)只测过同一账号，跨账号可用第二个本地账号补测。
- [双网卡本地发现](windows-port/tests-and-acceptance.md#补充验收)的多网卡隔离未经实测。

## 当前状态

Windows 默认工作区、非原生测试工程和原生桥共用[检查入口](../../tools/check.py)。Windows 仍是[候选设备](../../.agent/evidence/windows-host.md)。

| 部分 | 现状 |
|---|---|
| 跟踪器 TLS、凭据保存 | [直连、代理回环和密钥测试](../platforms/windows.md#跟踪器与凭据)通过 |
| 核心各包和 SQLite | 五包在 Windows 11 x64 本机通过。[SQLite](../platforms/windows.md#sqlite) 在 Defender 实时保护开启时通过日志、备份和强杀重开测试 |
| `ito-winfs-sys` | 已实现相对句柄打开、私有权限、身份、命名流、字节锁与刷新。见 [NTFS 复测方法](../platforms/windows.md#重新检查) |
| `ito-fs`、`ito-volume-sys` | [Windows 后端](../../adapters/ito-fs/src/os/windows.rs)只接纳本地 NTFS。[共享契约](../../tests/platform/roots.rs)和[平台测试](../../tests/platform/windows.rs)覆盖登记、读写、锁及记录。Linux 已验证新旧版本互读 |
| libtorrent 桥 | [构建脚本](../../native/ito-lt-sys/build.rs)支持本机 x64 MSVC 和 Ninja，使用动态发布版 C 运行库。[原生检查](../platforms/windows.md#原生桥)已在本机和托管运行器上通过 |
| 驱动网络 | [接口核对与本地发现](../platforms/windows.md#网络接口和端口)已限定授权接口，实测范围见[候选设备记录](../../.agent/evidence/windows-host.md#acceptance-boundaries) |
| 构建核对工具 | 已能核对 [MSVC 编译参数](../../tools/native/msvc.py)、[COFF 归档](../../tools/native/coff.py)和 [PE 程序](../../tools/native/pe.py)的依赖与函数来源 |
| 文件名检查 | [新目标](../../adapters/ito-fs/src/manifest.rs)已拒绝 `COM0` 和 `LPT0`，[既有回执](../../tests/contracts/files/legacy.rs)仍可重放 |
