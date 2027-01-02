# Windows 移植：测试与真机验收

本页说明 Windows 的测试、持续集成和宿主检查方法。[Windows 移植](../windows-port.md)已完成，依赖应用和特殊环境的待验项目见[各平台待验收项目](../mobile-and-desktop-checks.md)。

测试工程已在 Windows 本地 NTFS 上通过核心和原生检查。[文件测试](../../platforms/windows.md#文件测试)分普通用户、管理员 CI 和外部夹具三组，逐项记录[实测结果](../../../.agent/evidence/windows-contracts.md)。

## 测试

- **改写**　Windows 测试使用以下方式核对与 Unix 相同的行为。
  - `PermissionsExt` 改为 ACL 断言；
  - `FileExt` 改为带偏移的读写；
  - 强杀断言：`Child::kill` 在 Windows 上以退出码 1 终止进程，断言退出码为 1，并确认子进程没有写下正常退出的标记；
  - 强杀后重启：按[锁](files-and-locks.md#锁)的规定，在截止时间内轮询锁的状态。
  - 原生测试对端的 Python 运行器通过[共用模块](../../../native/ito-lt-sys/probe/supervisor.py)核对锁和退出状态。Unix 保持 `fcntl.flock` 和 `-SIGKILL`。Windows 使用[专用实现](../../../native/ito-lt-sys/probe/windows_io.py)。
    - Windows 上通过 `ctypes` 调用 `LockFileEx`，锁 2^62 处的单字节；
    - 原来锁目录的地方，改锁目录内的固定锁文件；
    - `Popen.kill` 在 Windows 上得到退出码 1，按 1 断言。
- **Windows 平台测试**　放在 `tests/platform/windows/`（`cfg(windows)`），系统调用层面的用例放在 `ito-winfs-sys` 内。覆盖：
  - 联接点、符号链接、卷挂载文件夹、云同步占位的拒绝；
  - 短文件名碰撞；
  - 命名流的创建、复制与丢弃；
  - 目录级大小写敏感；
  - ACL 继承、非私有目录、低完整性标签；
  - 共享冲突映射为 `Busy`；
  - 锁目录的私有性；
  - 卷根、`subst` 与网络盘的拒绝；
  - 2^62 锁对标准库整区间锁的冲突。
- **需要特权的用例**　
  - 目录和文件符号链接、通过 [SetFileShortNameW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfileshortnamew) 构造的确定短名碰撞均只在 CI 的管理员环境运行。
  - 平台脚本逐条要求成功回执，没有回执就不能勾选对应项，不允许静默跳过。
  - 普通用户在真机上用联接点验证重解析点拒绝。[管理员 CI 的三项回执](../../../.agent/evidence/windows-contracts.md#hosted-file-receipts)已取得，真实外部存储仍需单独验证。
- **Linux 专用的契约**　依赖 Linux 网络命名空间的模拟广域网契约仍只在 Linux 运行。

[密钥轮换契约](../../../tests/faults/keychain.rs)在 macOS 使用独立钥匙串，在 Windows 使用临时私有目录和当前用户的 DPAPI。两者都检查插入前后强杀、凭据版本、来源回收和重放回执。

## CI

- **工作流**　[Windows 原生通道](../../../.github/workflows/ci.yml)已接入。草稿 PR 不跑 macOS。合并前的[手动运行](../../../.agent/evidence/windows-ci.md#hosted-results)已覆盖 macOS、iOS 和 Windows 地址检查。

  | 通道 | 运行内容 |
  |---|---|
  | `Core (Windows, workspace)` 和 `Core (Windows, contracts)` | 默认工作区和测试工程（不含原生驱动）的格式、Clippy、测试及忽略项检查，另查默认工作区文档 |
  | `Native (Windows, release, workspace)` | CTest、`ito-lt-sys`、`ito-libtorrent`、`ito-profile` 和示例，另分两步运行[本地和管理员文件测试](../../platforms/windows.md#文件测试) |
  | `Native (Windows, release, contracts)` | 重启夹具、`libtorrent` 和 `libtorrent_peer` 契约测试，分别审计两个可执行文件（PE） |
  | `Native (Windows, address, workspace)` 和 `Native (Windows, address, contracts)` | 按上面两组分配[地址检查](../../../.agent/evidence/parallel-ci.md#windows-addresssanitizer)，分别构建和审计。仅限推送到 `main` 和手动触发，文件测试仍由普通发布版负责 |

  跟踪器与凭据由平台任务检查。普通发布版和地址检查各分两个并行作业，各自在 MSVC 上构建并审计原生桥和测试对端。每台机器上的回环契约仍串行运行。
- **入口**　Windows 使用 [tools/check.py](../../../tools/check.py)，Unix 上的 `check.sh` 调用同一入口。
- **工具链**
  - 用 `vswhere` 定位运行器上已安装的 VS，加载开发者环境，不引入第三方 Action；
  - Ninja 用 VS 自带的版本；
  - ccache 下载固定版本并核对 SHA-256；
  - 各作业的编译缓存键和恢复前缀相互独立，包含 MSVC 工具集与 Windows SDK 版本。
- **门禁**　[Windows 范围](../../../tools/native/changes.py)包含原生、平台、`adapters/ito-winfs-sys/` 和文件测试的独立输入。[门禁](../../../tools/native/gate.py)要求计划内的作业及其必需步骤逐项成功，计划外作业明确跳过。
- **耗时预算**　只在同一次 PR 检查中比较各项 Windows 作业与耗时最长的 Apple 作业。若有 Windows 作业耗时更长，先查各步骤耗时，保留全部用例和时限。草稿 PR 没有 Apple 作业可供比较。手动运行和推送到 `main` 的耗时仅供参考。

## 完整宿主验收

[开发机记录](../../../.agent/evidence/windows-host.md)区分本机验证和宿主验证。下面的检查面向最终宿主，结果不影响已完成的引擎验收。[性能诊断](../../reference/performance.md#windows-候选机诊断)不计入正式基线。

### 前置条件

[Windows 移植](../windows-port.md)的实现项全部完成，即原生桥能在 MSVC 下构建并有等价的原生检查，受管文件、接口核对和本地发现的多播接口限制都有 Windows 实现和平台测试。

### 验收项

1. **发布包与系统信任**　在构建机复查最终 EXE、随包 DLL 的架构和依赖。以普通用户在 Windows 11 x64 上启动发布包。C 运行库为动态链接时，核对 VC++ 运行库的来源。使用受控 HTTPS 跟踪器与合成凭据，验证系统信任的正确域名能收到公告，证书不可信时收不到。分别记录企业根、组策略及代理环境的结果。强制代理中断时，引擎不得直连跟踪器。没有相应环境的场景保留待验。
2. **代理网关整机出站（暂缓）**　宿主不得同时开放强制代理和 HTTPS 跟踪器。在受控环境中使用系统信任且带吊销地址的证书。先直连，分别确认网络能观察到中间证书、OCSP 和 CRL 的请求。原版的 [10 秒累计超时](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-certgetcertificatechain)只约束吊销信息获取。再换等效的新证书，避免命中缓存，启用[只查缓存的校验器](native-and-network.md#代理与证书吊销)。在受控网关上记录整机所有出站流量，完成一次经代理的 HTTPS 公告。另测缺少中间证书、已吊销的装订响应、代理中断和网关丢包。分别记录握手耗时与公告截止时间。任何代理外请求（包括被网关阻止的请求）都算验证失败，继续禁止同时启用强制代理和 HTTPS 跟踪器。
3. **首次监听**　准备另一台受控对端和隔离局域网。记录 Windows 版本、当前网络配置文件、防火墙状态和已有应用规则。保持防火墙开启，关闭公网发现和自动端口映射。每轮开始前在管理员会话中删除该程序的已有规则，并确认下方查询为空，再以普通用户启动。分两轮仅授权指定接口和端口，分别选择允许和拒绝。每轮记录提示、勾选的网络类型、生成的规则、宿主回读、系统端点及另一台机器发起的真实握手结果。规则按程序完整路径匹配，换安装路径会再次提示。组策略关闭通知或下发规则时记录规则来源。无提示时记录实际策略和结果，未观察到的交互保留待验。
4. **允许、拒绝与撤权**　允许后，授权范围内的 TCP 和已启用的 uTP 应能握手。拒绝后，外部对端不得建立入站连接。防火墙可能保留已绑定的套接字，宿主不能仅凭绑定成功宣称外部可达。随后在应用中撤销监听授权，确认宿主回读已关闭、入站连接排空、对应 TCP 和 UDP 端口释放，退出后再核对一次。
5. **端口独占（跨账号暂缓）**　目前[只测过同一账号](../../../.agent/evidence/windows-host.md#same-user-port-checks)，跨账号可用第二个本地普通账号补测。在最终构建监听期间，用同一账号和第二个账号的进程分别尝试以 `SO_REUSEADDR` 绑定引擎的 TCP 监听、uTP 和 DHT 端口，均须失败。Windows 允许后来者抢占未设置 `SO_EXCLUSIVEADDRUSE` 的端口。上游 libtorrent 的监听和 UDP 套接字设置了该选项，但忽略设置失败。

查询防火墙配置与该程序的规则：

```powershell
$exe = (Resolve-Path (Read-Host 'Listening executable')).Path
Get-NetConnectionProfile | Select-Object InterfaceAlias, NetworkCategory
Get-NetFirewallProfile | Select-Object Name, Enabled, DefaultInboundAction, AllowInboundRules, NotifyOnListen
Get-NetFirewallApplicationFilter -Program $exe | Get-NetFirewallRule |
    Select-Object DisplayName, Direction, Action, Profile, Enabled, PolicyStoreSourceType
```

在授权前、允许或拒绝后、撤权后及退出后分别取样。输入实际持有套接字的进程号，逐次对照授权的地址和端口。若有独立引擎进程，使用引擎进程号。每个端点须归属到 TCP 监听、uTP、DHT、本地发现或端口映射，出现无法归属的端点时判为失败。

```powershell
$itoPid = [int](Read-Host 'Engine process ID')
Get-NetTCPConnection -State Listen | Where-Object OwningProcess -eq $itoPid
Get-NetUDPEndpoint | Where-Object OwningProcess -eq $itoPid
```

**记录**　逐项保存宿主检查结论。绑定成功不能证明外部可达，代理回环测试也不能证明系统服务没有绕过代理。

### 补充验收

除上面五项，另补三项：
- **受控文件夹访问**　该功能默认关闭。开启后，未受信任的程序不能写入"文档""图片""音乐""桌面"等受保护目录。开启状态下在受保护目录内注册根并写入，应得到 `Unauthorized`，宿主须提示用户改选目录或允许该程序。
- **双网卡本地发现（暂缓）**　多网卡隔离未经实测。在有两块网卡的真机上只授权其中一块，另一块收到的多播必须被丢弃，并留档接口表与计数。
- **智能应用控制**　记录智能应用控制与 SmartScreen 的状态，以及发布包的签名和启动结果。

未测项保留在[各平台待验收项目](../mobile-and-desktop-checks.md)，正式基线归入[发布计划](../release.md#步骤)。
