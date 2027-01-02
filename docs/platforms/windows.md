# Windows

Ito 在 Windows 11 x64 上仅支持本地 NTFS，可以下载、选择文件和边下边播。做种需要[自行装配](../design/seeding.md#自行装配)。**宿主必须禁止同时使用强制代理和 HTTPS 跟踪器**，原因见[跟踪器与凭据](#跟踪器与凭据)。

**对应代码**　[ito-fs/windows](../../adapters/ito-fs/src/os/windows.rs)、[ito-winfs-sys](../../adapters/ito-winfs-sys/src/lib.rs)、[ito-credentials/windows](../../adapters/ito-credentials/src/windows.rs)、[ito-tracker](../../adapters/ito-tracker/src/lib.rs)

## 已经验证

持续集成用 x64 MSVC 并行检查默认工作区（`Core (Windows, workspace)`）和不含原生驱动的测试工程（`Core (Windows, contracts)`）。两项均需通过。文件管理与 Unix 共用登记、租约、读写、选集和强杀重启测试。

### 受管文件

普通用户可在本地 NTFS 上登记已有私有空目录，或用 `Root::create_and_register` 新建受保护的子目录。完整路径最长 259 个 UTF-16 代码单元。详见[文件归属](../design/file-ownership.md#登记目录)。

新建载荷文件和边界文件时，Ito 在写入前把文件设为[稀疏文件](../../.agent/evidence/windows-sparse.md)。先写靠后的分片时，NTFS 无需为前面的空洞分配等量空间。空洞读出的零不能证明分片已校验。设置失败时，准备操作报错，不再用同名文件重试。已有文件、数据库、锁和标记文件的分配方式不变。

[Windows 专用测试](../../tests/platform/windows.rs)独立核对命名流、封印和租约中的文件编号，也检查路径长度、共享冲突、继承权限、低完整性标签和锁的释放。ReFS 仍返回 `Unavailable`。

### SQLite

在本地 NTFS 上为每个配置选用当前用户所有的私有目录。其他普通用户不能写这个目录，也不能通过继承权限写进 SQLite 新建的日志和共享内存文件。权限不合格时，Ito 在创建锁文件前就会拒绝打开。新建的主库和备份使用受保护的访问控制列表。

目录路径不能经过联接点、符号链接或云同步目录。打开配置和发布独立备份时，Ito 各在最终目录上查询一次所属同步根，即使子目录还没有云标记也会拒绝。主库、锁文件和日志文件都只能有一个硬链接。

配置的数据库完整路径最多 231 个 UTF-16 代码单元，其中文件名最多 227 个。这样可为升级备份后缀 `.before-v999-99.bak` 和锁文件后缀 `.ito-lock` 预留 28 个代码单元。还原时也受这两个上限约束。如果备份路径或文件名过长，先把备份复制到符合上限的较短路径，再还原副本。

[备份](../design/storage.md#备份和还原)会先在目标目录里写好并刷新临时文件，再写穿改名，最后刷新所在目录。已有同名文件会保留。开着 Defender 实时保护时，日志读写、检查点、备份和强制结束进程后重开都通过了[本机测试](../../.agent/evidence/platforms.md#windows-sqlite)。

### 目录刷新

普通用户在两个本地 NTFS 卷上分别新建文件和子目录，刷新父目录都成功了。现有恢复测试覆盖强制结束进程，尚未验证真实断电后目录项能否保留。结果见[平台实测记录](../../.agent/evidence/platforms.md)。

### 原生桥

在 x64 Visual Studio 开发者终端中启用项目的 Python 环境，准备好 CMake、Ninja 和 MSVC 的 x64 AddressSanitizer 组件。本机可以用独立的 CMake 和 Ninja。复现[持续集成的工具选择](../../tools/windows/msvc.ps1)时，在 Visual Studio Installer 中选择“用于 Windows 的 C++ CMake 工具”和“C++ AddressSanitizer”。首次构建需要联网获取锁定的依赖，之后两轮检查都离线运行。先后运行，避免多个回环测试同时占用端口。

```powershell
$env:PYTHON3 = python -c "import sys; print(sys.executable)"
cargo fetch --locked
cargo fetch --locked --manifest-path tests/Cargo.toml
python -X utf8 -B tools/native/fetch.py
python -X utf8 -B tools/check.py native --release
python -X utf8 -B tools/check.py native --release --sanitizer address
```

检查会运行 ABI 布局示例，核对桥、libtorrent 和测试对端的编译参数、静态库成员、函数来源及 DLL 依赖。地址检查使用动态运行库。两轮[本机验证](../../.agent/evidence/platforms.md#windows-native-bridge)均已通过。

### 网络接口和端口

监听授权中的地址必须同时属于一块已启用的网卡。IPv4 接口索引和非零的 IPv6 接口索引都要与授权相符。任一地址迁走、消失或归属不明确时，不能继续确认原来的授权。

本地发现允许多个客户端共用 UDP 6771。接收端按授权索引加入多播组，每次核对时重新查找本机地址。只接收从该接口送到指定组的完整报文。其他接口、缺少接口信息或截断的报文都占用本轮 32 次读取中的一次。发现的对端仍要单独获得连接授权。

TCP 监听、uTP 和 DHT 使用独占端口。子进程不会继承桥创建的套接字。[回环测试](../../.agent/evidence/windows-host.md#same-user-port-checks)只测过同一账号下的端口争用。尚未实测跨账号独占和双网卡之间的多播隔离。

### 跟踪器与凭据

强制使用 SOCKS5 代理时，HTTPS 跟踪器仍须通过 Windows 的系统信任、域名、用途和有效期检查。Ito 要求校验器只用本机已有的证书、缓存及服务器随握手提供的材料，禁止另行下载中间证书、证书吊销列表或联网查询证书状态。

服务器在握手中附带的证书状态响应称为 OCSP 装订。已确认吊销时拒绝连接。查不到吊销状态时，沿用原有系统校验策略。若服务器没有发齐中间证书，本机也补不齐，公开种子的公告返回 `TrackerError::Forbidden`，私有种子返回 `TrackerError::Unavailable`。宿主应检查证书链，不能切换到直连重试。直连仍用原版系统校验器。

代理模式下不会自动更新根证书。如果所需的受信任根证书尚未安装，直连能成功的跟踪器也可能校验失败，错误按上面的种子类型区分。若本机无法初始化代理所需的证书校验器，则返回 `TrackerError::TrustUnavailable`，保留当前私有站点。

[本机回环测试](../../.agent/evidence/windows-proxy-tls.md)覆盖证书地址和装订响应，无法观察所有系统服务。Windows 校验证书时仍可能绕过代理联网，暴露用户的 IP 地址。在[受控网关核对整机出站](../plans/mobile-and-desktop-checks.md#代理与证书检查)通过前，宿主不得同时开放强制代理和 HTTPS 跟踪器。

密钥由 Windows 数据保护接口（DPAPI）绑定当前用户。换用户，或把文件复制到别的电脑，都解不开。凭据测试覆盖并发写入、拒绝损坏或被挪用的文件、强制结束进程后重新打开，以及更换密钥。

## 进程退出证明

受管配置从 [`.ito-life` 记录](../design/storage.md#windows-进程寿命锁记录)读取上次持有者的进程编号和创建时间。Windows [只查本机](../../adapters/ito-process-sys/src/windows.rs)，不保存电脑或系统启动标识。休眠和快速启动都不能证明进程退出。适用范围见[平台表](README.md#进程退出证明)和[单机挂载条件](../design/crash-recovery.md#旧写者和宿主一起消失时)。

Ito 用同一个进程句柄查询创建时间，并以零等待时间调用 `WaitForSingleObject`。即使退出码是 259、进程对象仍被引用，也以等待结果为准。创建时间相同且进程仍在运行时，打开和还原都返回 `Busy`，锁记录不变。编号不存在、创建时间不同或进程已退出时，继续核对数据库、锁和文件占用。无权查询或调用出错时不给证明，也不靠磁盘序号或进程序号推断，见[长期受阻的处理办法](../guides/troubleshooting.md#停不下来放不开文件)。

日常检查用固定的父目录复查权限和两个文件的身份。未被上次记录覆盖的执行不会触发查盘。对符合条件的执行，Ito 从盘符根目录逐级检查路径，独立打开锁文件并确认加锁冲突，最后再核对一次资格。释放时用原先固定的目录刷新。见[句柄用量实测](../../.agent/evidence/windows-directory-checks.md)。

旧进程退出后，即使子进程仍拿着继承的句柄，另一个进程也可能已经能加锁。Ito 打开的数据库、锁和载荷文件句柄均不可继承。[继承测试](../../tests/platform/windows/locks/inheritance.rs)在子进程仍存活时逐个核对这些文件，并用一个允许继承的文件做对照。

## 持续集成

[工作流](../../.github/workflows/ci.yml)每次运行核心检查。跟踪器和凭据由平台任务按变更范围检查。影响原生桥、平台代码或受管文件测试的改动会触发两个并行的发布版作业，各自构建和审计。推送到 `main` 或手动触发时，同一范围另跑两个独立的 AddressSanitizer 地址检查作业，各自限时 90 分钟。

单独复现[一组原生检查](../plans/windows-port/tests-and-acceptance.md#ci)时，在 `python -X utf8 -B tools/check.py native --release` 后加 `--windows-suite workspace` 或 `--windows-suite contracts`。地址检查先加 `--sanitizer address`，再加对应的分组选项。两种构建省略 `--windows-suite` 都会覆盖各自的两组原生测试。普通发布版的工作区作业还要分步运行[本地和管理员文件测试](#文件测试)。托管运行器的管理员权限不能证明普通用户能刷新目录，也不能替代外部存储夹具。

## 实测范围与限制

[一台开发机](../../.agent/evidence/windows-host.md#environment)上的回环测试覆盖了[下载和做种](../../.agent/evidence/windows-engine-writeback.md#throughput)以及[下载中的播放和检查点](../../.agent/evidence/windows-multifile-checkpoints.md)。这台机器仅用于诊断，尚无正式性能基线。较慢的卷还没有测过。

选中大量文件时，每次保存检查点都可能卡住播放和进度查询。选中 256 个各 7 MiB 的文件时，两次检查点都让播放等待了约 0.7–0.8 秒，进度查询最长等待约 0.79 秒。

宿主还需要验证发布包启动、防火墙提示和受控文件夹访问。跨账号端口独占、双网卡多播隔离和特殊目录测试的条件见[各平台待验收项目](../plans/mobile-and-desktop-checks.md)。

## 重新检查

在 x64 的 Visual Studio 开发者终端里，以普通用户运行：

```powershell
python -X utf8 -B tools/check.py
python -X utf8 -B tools/check.py platform x86_64-pc-windows-msvc --exercise
```

单独检查目录刷新时，在本地 NTFS 卷上选一个已有、可写的目录。检查会在里面创建临时子目录，清理完成后才输出回执。

```powershell
python -X utf8 -B tools/check.py windows-volume NTFS (Read-Host 'NTFS 目录的绝对路径')
```

只有命令成功退出并输出 `ITO_DIRECTORY_FLUSH_OK NTFS` 才算通过。管理员进程、卷类型不符或缺少回执都会失败。

### 文件测试

在普通用户的开发者终端执行 `python -X utf8 -B tools/check.py windows-files local`。需要本地 NTFS 临时目录、一个空闲盘符和设置[目录大小写敏感](https://learn.microsoft.com/zh-cn/windows/wsl/case-sensitivity)的能力。检查只改动临时夹具，建立的 `subst` 别名按目标精确删除。还会在新建的临时目录中登记 Cloud Files 同步根，不连接云服务。测试会确认创建被拒绝后没有留下空目录，注销同步根后能用原名重试，最后清理临时目录。

文件测试使用发布版构建。以下命令共用前缀 `python -X utf8 -B tools/check.py windows-files`。每项都要成功退出，并为组内每条用例各输出一次 `ITO_WINDOWS_FILE_OK` 和完整测试名。缺少环境会失败。本地组也逐条核对进程观察、未封存任务恢复和旧进程丢锁等用例。覆盖范围见[文件实测记录](../../.agent/evidence/windows-contracts.md)和[退出证明实测记录](../../.agent/evidence/windows-exit-proof.md)。

| 参数 | 运行条件 |
|---|---|
| `admin` | 仅限提升权限的 GitHub Actions 运行器。临时目录须支持短名。分别验证文件、目录符号链接与确定的短名碰撞 |
| `mount 目录` | 本地盘符下已挂载卷的文件夹，普通联接点不满足条件 |
| `cloud 目录` | Cloud Files 已标记为占位符的目录，需要能读取重解析点本身的元数据 |
| `network 盘符根路径` | 已连接的映射网络盘，路径要含盘符后的反斜杠 |

后三项只查询指定夹具，不挂载卷、不注册同步服务、不建立共享。目录须用绝对路径，上级目录不能有重解析点。云占位检查不验证同步服务是否在线。

### 重新挂载检查

这项[手动检查](../../.agent/evidence/windows-exit-proof.md)不在持续集成里运行。需要本地 NTFS、一个空闲盘符和同一用户的两个 x64 PowerShell 7 终端。**只给管理新建 VHDX 的脚本提升权限。** 不传入现有镜像、磁盘编号或盘符。先在普通用户开发者终端进入仓库根目录，运行以下命令。

```powershell
cargo build --locked --manifest-path tests/Cargo.toml --bin remount_probe --target-dir target/remount
if ($LASTEXITCODE -ne 0) { throw 'remount_probe build failed' }
$probe = (Resolve-Path -LiteralPath target/remount/debug/remount_probe.exe).Path
pwsh -NoProfile -File tools/windows/remount-owner.ps1 -Probe $probe
```

[普通用户脚本](../../tools/windows/remount-owner.ps1)会输出一条带随机会话编号的命令。保持窗口打开，在同一仓库根目录的管理员终端执行这条命令。不要手动选择、格式化或卸载任何磁盘。

1. [管理员脚本](../../tools/windows/remount.ps1)新建 256 MiB 的 VHDX，核对新镜像对应的磁盘编号和新分区后才格式化为 NTFS。
2. [普通用户进程](../../tests/src/bin/remount_probe/process_lock/windows.rs)绑定写者，在首次封存前停住。管理员脚本核对卷所属的磁盘和分区，强制卸载，拆下镜像再接回。盘符要相同，磁盘编号可以改变。
3. 旧进程通过原句柄写入载荷、在原目录中创建文件、提交数据库事务都必须失败。新进程应能加锁，但打开和还原都须返回 `Busy`，记录逐字节不变。若出现 `STALE WRITE SUCCEEDED`，立即停止验收并保留失败信息。
4. 强行结束旧进程后，新进程接手原任务，再次打开核对任务和文件占用。两个脚本都须成功退出，普通终端应依次出现 `STALE WRITES REFUSED`、`BUSY UNCHANGED`、`OWNER KILLED`、`RECOVERED TWICE` 和 `CLEAN`。最后一项确认临时镜像已拆下并删除。

### 常见问题

- 链接时报机器类型冲突：终端是 x86 环境，要换成 x64。
- 测试对端报告监听错误 `10013` 时，对照报错端口检查 TCP 和 UDP 各自的系统保留段。保留系统配置，记录错误码、端口和套接字类型。
- 写入密钥前就报错：先看 Defender 保护历史有没有拦截临时文件，不要靠关闭防护来通过。
- 连接已关闭的本机端口，约 2 秒后才会被拒绝，这是正常现象。
- 路径过长或没有权限：把仓库放到短路径，避开同步盘和受控文件夹。

各项检查的范围见[Windows 移植](../plans/windows-port.md)。
