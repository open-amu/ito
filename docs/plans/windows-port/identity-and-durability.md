# Windows 移植：身份、落盘与数据库

本页规定 Windows 上怎样识别文件、写入落盘、处理重名和链接，以及数据库的相应要求。总体安排见[Windows 移植](../windows-port.md)。

## 身份与戳记

- **对象身份**　[`Object`](../../../adapters/ito-fs/src/object.rs) 的 `inode` 已扩为 `u128`。Unix 后端将原有编号零扩展后比较，[写入 v1 记录](../../../adapters/ito-fs/tests/v1_unix_records.rs)时仍用 8 字节大端序，超出范围就拒绝。
- **卷身份**　Windows 的 `VolumeId` 取 `FILE_ID_INFO.VolumeSerialNumber`：
  - 64 位序列号写入前 8 个字节，第 9 个字节为 1（NTFS），其余为 0，序列号为 0 时拒绝。[卷检查](../../../adapters/ito-volume-sys/src/windows.rs)为 ReFS 保留编号 2，但拒绝注册。
  - 不用卷对象 ID：它只有 NTFS 支持，而且可能从未设置。
  - 克隆盘会共用序列号，由根封印再核对一次，与 Linux 共用 UUID 的处理相同。
- **封印与记录**　格式标记分别为 `ito-root-win-v1` 与 `ito-group-win-v1`，身份字段写 16 字节文件 ID。各平台的格式互不兼容，根目录换操作系统后按 `Unauthorized` 拒绝。
- **戳记数据流**
  - 名称 `:ito.artifact.v1:$DATA` 对应 `user.ito.artifact.v1`，`:ito.root.v1:$DATA` 对应 `user.ito.root.v1`。
  - 以对象句柄为 `RootDirectory`、以 `FILE_CREATE` 创建，对应 `XATTR_CREATE`。
  - 数据流不超过 64 KiB，读取时核对精确长度。
  - 目录同样使用命名流，NTFS 支持目录上的命名流。
  - `ito-winfs-sys` 的测试须证明在 NTFS 上能相对文件和目录句柄创建和读取流。
- **支持探测**　注册时查询根上的戳记流：
  - 返回"不存在"才视为支持；
  - 已存在时返回 `Unauthorized`；
  - 返回"不支持"时返回 `Unavailable`。
- **复制**　复制文件会带上命名流，戳记里绑定的文件 ID 会让副本被拒绝。归档或同步工具丢弃数据流的，按篡改处理。

## 读写与持久化

- **逻辑游标**　所有读写都带偏移。Pin 自己维护顺序读的位置，从不依赖文件指针。底层调用单次不超过 1 GiB，循环直到写完，语义与 `write_all` 相同。
- **追加写**　只追加的成员以 `FILE_READ_DATA` 加 `FILE_APPEND_DATA`、不含 `FILE_WRITE_DATA` 的权限打开，系统保证每次写入都落在文件末尾，对应 `O_APPEND`。`LockFileEx` 要求句柄具有读或写权限，仅追加的句柄不能加锁，因此另加读数据权限，追加语义不变。`ito-winfs-sys` 的测试须证明每种句柄都能在 2^62 处加锁。支持偏移的成员以读写权限打开，从不带追加权限。
- **文件刷新**　`FlushFileBuffers` 需要写权限，只在写者句柄上调用。
- **目录刷新**　新建目录项后，以固定的父目录句柄和空名称重新打开同一个目录，申请添加文件、添加子目录、读属性和同步权限。核对完整身份后调用 `FlushFileBuffers`。[受管文件目录刷新](../../../adapters/ito-fs/src/os/windows.rs)失败返回 `Unavailable`。
- **已验证的范围**　普通用户已在 NTFS 上验证目录刷新。恢复测试只确认强制结束进程后可以恢复。
- **真实断电**　归入[发布计划](../release.md#步骤)。Windows 上需覆盖新建容器与目录、新建文件并安装戳记、写入封印与租约、写者刷新和发布 SQLite 备份。

## 共享模式

| 句柄 | 访问权限 | 共享 |
|---|---|---|
| 祖先与容器目录 | 列目录、遍历、读属性、`READ_CONTROL`、`SYNCHRONIZE`，新建时另加添加文件或子目录 | 读、写 |
| 写者文件 | 读写数据。只追加的成员为读数据加仅追加。另含读属性、`READ_CONTROL`、`SYNCHRONIZE` | 读、写 |
| 读者文件 | 读数据、读属性、`READ_CONTROL`、`SYNCHRONIZE` | 读、写 |
| 锁文件与租约文件 | 读数据、读属性、`SYNCHRONIZE` | 读、写 |

- **不授予删除共享**　所有句柄都不授予 `FILE_SHARE_DELETE`。固定期间文件与目录不能被删除或改名，资源管理器提示"正在使用"。这比 Unix 更严格，属于预期行为。
- **写者共享写权限**　重选时，新的载荷句柄会在旧句柄卸下前打开，所以写者必须共享写权限。单一写者由容器写者锁保证，不依赖共享模式，与 Unix 相同。外部改写由审计发现。
- **`ERROR_SHARING_VIOLATION` 映射为 `Busy`**　第三方杀毒软件或索引服务短暂占用文件时，宿主重试即可。

## 名称等价

- **冲突键**　持久化的 `key()` 不改，否则已保存的清单会在 `validate` 时变成 `InvalidPlan`。新受理的目标在 `preflight` 里另算一个更严的折叠键，只用于冲突检查，不落盘。算法是"NFD → 全量大写 → 全量小写 → NFD"，能覆盖：
  - NTFS 大写映射表合并的 `ς/σ`、`ſ/s`、`µ/μ`、`ı/i`；
  - APFS 的大小写折叠。

  这个键在少数情况下更保守，例如把 `ß` 和 `ss` 视为冲突，只会多拒绝，不会漏判。折叠后超过 `MAX_KEY_BYTES` 的按 `OutOfRange` 拒绝。Unix 与 Windows 共用这条规则。
- **兜底**　独占创建保证两个名字不会指向同一对象。冲突键只用来提前、干净地拒绝。
- **短文件名**　卷开启 8.3 短名时，名字查找也会匹配短名。处理方式：
  - 新建用 `FILE_CREATE`，撞上短名时创建失败，按 `Unauthorized` 处理；
  - 按名字查找到其他对象时，戳记中的路径不符，也按 `Unauthorized` 处理。

  目标名中含 `~数字` 的不额外拒绝。
- **目录级大小写敏感**　注册时查询并记录 `FILE_CASE_SENSITIVE_INFORMATION`，只用于诊断。容器继承根目录的标志。冲突键对大小写敏感的目录同样适用。
- **保留名**　按 [Naming Files](https://learn.microsoft.com/windows/win32/fileio/naming-a-file) 补入 `COM0` 与 `LPT0`，在 `ito-fs` 的 `preflight` 中拒绝。不改 `Target::check`，因为 `Manifest::check` 校验已保存的清单时会调用它。

## 重解析点与云同步目录

- **一律拒绝**　每一级都带 `FILE_OPEN_REPARSE_POINT` 打开，再查询 `FileAttributeTagInformation`。只要带 `FILE_ATTRIBUTE_REPARSE_POINT` 就返回 `Unauthorized`，不区分标签：符号链接、联接点、卷挂载文件夹、云同步目录（`IO_REPARSE_TAG_CLOUD_*`）、应用执行别名都会被拒绝。
- **云同步目录**　同步引擎会移动文件或把文件转为占位文件，与独占所有权冲突。目录在转为占位文件之前可能没有云标签。Ito 用 `CfGetSyncRootInfoByHandle` 查询一次所属同步根。新建前查父目录，登记或打开已有目录时查目标目录，详见[文件所有权](../../design/file-ownership.md)。查到同步根就返回 `Unauthorized`。
- **使用习惯的影响**　OneDrive 的文件夹备份会把桌面、文档、图片等目录移进同步目录，"下载"不在其中。
- **宿主提示**　宿主可以根据 `Unauthorized` 提示用户改选不在同步目录、链接或挂载文件夹下的位置。

## 错误映射

| `StoreFailure` | Win32 / NTSTATUS |
|---|---|
| `Busy` | `ERROR_SHARING_VIOLATION`、`ERROR_LOCK_VIOLATION`、`ERROR_TOO_MANY_OPEN_FILES`、`STATUS_INSUFFICIENT_RESOURCES` |
| `Unauthorized` | `ERROR_ACCESS_DENIED` 与 `STATUS_ACCESS_DENIED`（含受控文件夹访问拦截）、`ERROR_FILE_EXISTS`、`ERROR_ALREADY_EXISTS`、`STATUS_OBJECT_NAME_COLLISION`、`STATUS_REPARSE_POINT_ENCOUNTERED`、`STATUS_STOPPED_ON_SYMLINK`、`STATUS_FILE_IS_A_DIRECTORY`、`STATUS_NOT_A_DIRECTORY`、`ERROR_NOT_SAME_DEVICE`、`STATUS_TOO_MANY_LINKS`、`STATUS_OBJECT_NAME_INVALID`、`ERROR_CANT_ACCESS_FILE`、`STATUS_CLOUD_FILE_*` |
| `OutOfRange` | `ERROR_FILENAME_EXCED_RANGE`、`STATUS_NAME_TOO_LONG` |
| `Full` | `ERROR_DISK_FULL`、`ERROR_HANDLE_DISK_FULL`、`ERROR_DISK_QUOTA_EXCEEDED` |
| `Unavailable` | 找不到对象或路径、`STATUS_DELETE_PENDING`、介质移除、设备未就绪等其余错误 |

- **对齐 Unix**　[Unix 后端](../../../adapters/ito-fs/src/os/unix.rs)已将 `EDQUOT` 和 `ENOSPC` 都映射为 `Full`。Windows 的配额耗尽也按上表处理。
- **写入失败与载荷查找**　写入失败照旧返回 `OutcomeUnknown`。载荷查找时，"不存在即 `Unauthorized`"的规则沿用 Unix 实现。

## SQLite

- **私有性**　Unix 沿用 `0600`。Windows 上 SQLite 自己创建的 `-wal` 与 `-shm` 会继承所在目录的权限。
  - Windows 上[建库和打开前](../../../adapters/ito-sqlite/src/open/file/windows.rs)，按[私有性](files-and-locks.md#私有性)核对数据库所在目录，也检查仅供文件继承的写权限，不满足时返回 `Configuration`。
  - `reserve` 经 `ito-winfs-sys` 以受保护 DACL 独占创建主库，随后刷新文件和父目录。创建后任一步刷新失败都返回 `OutcomeUnknown`。
- **硬链接**　打开前以不跟随重解析点的方式检查主库、锁文件和已有旁文件的 `NumberOfLinks == 1`。用主库句柄取得长文件名，按长名重开并核对身份后再选锁。
- **符号链接**　SQLite 只在 Unix VFS 的完整路径解析中报告符号链接，Windows VFS 忽略 `SQLITE_OPEN_NOFOLLOW`。因此 Ito 自行检查主库文件与所在目录不是重解析点。目录私有保证了检查与打开之间无法被替换。
- **[备份发布](../../../adapters/ito-sqlite/src/open/backup/windows.rs)**　`tempfile` 在 Windows 上改名时不带写穿标志。`ito-winfs-sys` 按以下顺序发布。
  1. 刷新临时文件。
  2. 用 `MOVEFILE_WRITE_THROUGH` 改名，不带 `MOVEFILE_REPLACE_EXISTING`，保留已有的同名文件。
  3. 按[读写与持久化](#读写与持久化)刷新目录。改名后刷新失败时，保留备份并返回 `OutcomeUnknown`。
- **资料库锁**　语义不变，见[锁](files-and-locks.md#锁)最后一项。
- **实时防护**　在 Defender 实时保护开启时运行 SQLite 适配器的测试，覆盖 WAL 读写、检查点、备份和强杀后重开。[本地 NTFS 实测](../../../.agent/evidence/platforms.md#windows-sqlite)不含掉电和 ReFS。
