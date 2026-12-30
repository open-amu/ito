# Windows 移植：打开、加锁与权限

本页规定 Windows 上怎样打开受管文件、加锁和判断目录是否私有。总体安排见[Windows 移植](../windows-port.md)。

## 分层与新包

Windows 系统调用按[开发规范](../../guides/development-rules.md)集中在 `-sys` 包中，`ito-fs` 和 `ito-sqlite` 只调用安全接口，继续 `#![forbid(unsafe_code)]`。

| 包 | 内容 | 允许的依赖方 |
|---|---|---|
| `ito-volume-sys`（已有） | 新增 Windows 模块，按句柄返回卷身份，见[身份与戳记](identity-and-durability.md#身份与戳记) | 仅 `ito-fs`，与现状相同 |
| `ito-winfs-sys`（新建，位于 `adapters/`） | 相对句柄打开、属性与重解析标记、`FILE_ID_INFO`、链接数、ACL 检查与受保护 DACL、字节区间锁、命名流、刷新、写穿改名、错误码归类、当前用户锁目录 | `ito-fs`、`ito-sqlite` |
| `ito-lt-sys`（已有） | 新增 Windows 多播模块：`IP_PKTINFO`、`WSARecvMsg` 与本机地址到接口索引的查询 | 现有依赖方不变 |

- 三个包的 Windows 部分直接依赖 `windows-sys`，在根 `Cargo.toml` 统一声明版本，PR 写明用途、许可（MIT 或 Apache-2.0）、维护状况与替代方案。`windows-sys` 已经是锁文件中的传递依赖。
- 在 [architecture.json](../../../tools/architecture/architecture.json) 登记 `ito-fs → ito-winfs-sys`、`ito-sqlite → ito-winfs-sys`。在[架构测试](../../../tools/architecture/test_cargo.py)中补反例：runtime、engine、驱动与 `ito-volume-sys` 都不能依赖 `ito-winfs-sys`。
- `ito-winfs-sys` 只做文件系统调用，不放网络接口。每个对外函数写 `// SAFETY:`，并测试错误长度、缓冲不足、重复关闭句柄和无效句柄。
- 平台选择用 `cfg` 模块，不引入 trait。平台不会在运行时替换。

## 受管文件

Windows 后端实现与 Unix 后端相同的 `FileRoot`、`PayloadRoot` 契约，同一组契约测试在两个后端上运行。

**拆分方式**　`ito-fs` 已拆成两层。

- 共享层负责[清单校验](../../../adapters/ito-fs/src/manifest.rs)、[戳记](../../../adapters/ito-fs/src/stamp.rs)与[封印](../../../adapters/ito-fs/src/root/owner.rs)内容、[租约记录](../../../adapters/ito-fs/src/guard.rs)、[审计节奏](../../../adapters/ito-fs/src/pin.rs)和句柄组装。
- [平台入口](../../../adapters/ito-fs/src/os.rs)用 `cfg` 选择 [Unix 后端](../../../adapters/ito-fs/src/os/unix.rs)或 [Windows 后端](../../../adapters/ito-fs/src/os/windows.rs)。Windows 后端实现同名同签名的自由函数，受[目录刷新条件](identity-and-durability.md#读写与持久化)约束。

拆分须保留 Unix 行为。配额耗尽的[错误映射](identity-and-durability.md#错误映射)单独变更。按[性能测试](../../guides/performance-testing.md)在同一台 macOS 真机上交错比较，见[整组改动的测量范围与结果](../windows-port.md#步骤)。

| 现有的 Unix 语义 | 用途 | Windows 规定 |
|---|---|---|
| 从 `/` 开始用 `openat` 和 `O_NOFOLLOW` 逐级打开 | 每一级只相对已固定的父目录解析，拒绝链接 | `NtCreateFile` 以父目录句柄为 `RootDirectory` 打开单个名字，带 `FILE_OPEN_REPARSE_POINT`，打开后查询属性，发现重解析点即拒绝。从卷根开始 |
| 目录 `flock`：祖先共享锁、注册独占锁 | 防止嵌套注册 | 目录句柄上不使用 `LockFileEx`。改锁当前用户锁目录中的锁文件，按卷与文件身份命名 |
| 目录 `flock`：容器写者独占锁 | 单一写者 | 改锁租约文件上的固定字节 |
| 租约文件 `flock` | 读者共享、排空独占 | 同一租约文件上的另一个固定字节 |
| 已固定文件上的 `flock` 共享锁 | 表明文件仍被 Ito 打开 | `LockFileEx` 共享锁会让所有句柄（包括持锁者）都不能写锁定区域，Rust 标准库又锁定整个 `0..u64::MAX` 区间，照搬会让写入失败。改锁偏移 2^62 处的单个字节 |
| `(st_dev, st_ino)` | 对象身份 | `FILE_ID_INFO` 的 64 位卷序列号与 128 位文件 ID |
| 属主 uid 与 `mode & 022` | 只属于当前用户 | 见[私有性](#私有性) |
| `nlink == 1` | 拒绝硬链接 | `FILE_STANDARD_INFO.NumberOfLinks == 1` |
| xattr 与 `XATTR_CREATE` | 戳记绑定 | 命名数据流，相对对象句柄以 `FILE_CREATE` 原子创建 |
| `pread`、`pwrite` 不移动游标 | 定位读写 | 同步句柄上带偏移的读写仍会更新文件指针。Pin 自行维护逻辑游标 |
| 目录 `fsync` | 创建后落盘 | 见[读写与持久化](identity-and-durability.md#读写与持久化) |

[LockFileEx](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-lockfileex) 与[字节区间锁](https://learn.microsoft.com/windows/win32/fileio/locking-and-unlocking-byte-ranges-in-files)的说明载明了共享锁的写入限制，以及锁在进程终止后不保证立即释放。[FILE_ID_INFO](https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-file_id_info) 载明了 128 位文件 ID 与卷序列号的组合。

## 路径与逐级打开

- **路径解析**　按 `std::path` 组件解析：
  - 只接受 `Prefix::Disk` 或 `Prefix::VerbatimDisk`，后接根目录与普通组件；
  - 其余前缀、`.`、`..`，以及以点或空格结尾、含 `:` 的组件，一律 `Unauthorized`。Win32 会悄悄去掉结尾的点和空格，而相对句柄打开按原样处理，两者会指向不同对象。
- **卷根**　用 `\??\X:\` 打开盘符根目录，然后核对三项：
  - 设备类型为磁盘，且不带 `FILE_REMOTE_DEVICE`。网络盘在网络等级交付前返回 `Unavailable`。
  - `FileNameInformation` 为 `\`，即句柄确实是卷根。`subst` 盘符解析到普通目录，返回 `Unauthorized`。
  - 只接受文件系统名为 `NTFS` 且卷标志含 `FILE_PERSISTENT_ACLS` 与 `FILE_NAMED_STREAMS` 的卷。ReFS 暂不支持，返回 `Unavailable`。其他卷见[磁盘等级](../volume-support/levels.md#等级)。
- **逐级打开**　
  - 之后每一级只以上一级句柄为根打开单个名字。
  - 卷根不加锁，与 Unix "不锁 `/`" 一致。最多 128 级。
  - 祖先上发现 `.ito-owner` 时返回 `Unauthorized`。
- **重复核对**　`verified_root` 照旧逐级按名字重新打开并比较身份。目录句柄不授予删除共享（见[共享模式](identity-and-durability.md#共享模式)），持有期间路径无法被改名。重新核对作为第二道防线保留。
- **短文件名**　根路径中的短文件名照常解析，不做规范化。锁按对象身份命名，同一目录的不同写法会落到同一把锁上。

## 锁

- **锁目录**
  - 位置是 `<LocalAppData>\Ito\fs-locks`，用 `SHGetKnownFolderPath(FOLDERID_LocalAppData)` 取得。
  - 按[私有性](#私有性)创建和核对。路径上不能有重解析点，取不到或核对失败时返回 `Unavailable`。
  - 同一用户的所有登录会话（本机与远程桌面）共用此目录，锁在会话之间有效。
  - 不同用户之间的重叠注册已由根目录私有与"首次注册时目录为空"排除。
- **锁文件命名**　`<卷序列号 16 位十六进制>-<文件 ID 32 位十六进制>.lock`。只创建，从不删除，避免删除后另一进程锁到新建的同名文件。数量只随注册过的根及其祖先增长。
- **字节区间**

  | 对象 | 偏移 | 锁 |
  |---|---|---|
  | 祖先目录的锁文件 | 0，长度 1 | 共享 |
  | 根目录的锁文件 | 0，长度 1 | 注册时独占 |
  | 租约文件 `.ito-lease-*` | 2^62 | 读者共享，排空独占 |
  | 租约文件 `.ito-lease-*` | 2^62 + 1 | 容器写者独占 |
  | 已固定的文件 | 2^62 | 共享 |

  2^62 远超 NTFS 的最大文件长度，数据读写不会进入锁定区间。租约记录从偏移 0 读取，不受影响。现有测试用标准库整区间锁探测"文件仍被打开"，在 Windows 上同样会冲突，语义保持。
- **一律用 `LOCKFILE_FAIL_IMMEDIATELY`**　`ERROR_LOCK_VIOLATION` 映射为 `Busy`。
- **注册自检**　注册取得独占锁后，另开一个独立句柄尝试共享锁，必须失败，否则返回 `Unavailable`。这与 Unix 的自检相同。
- **崩溃后释放**　进程终止后锁由系统释放，但不保证立即释放。宿主按现有约定对 `Busy` 退避重试。强杀后重启的测试在截止时间内轮询锁的状态，不断言立即成功。
- **资料库锁文件**　`.ito-lock` 继续使用标准库整区间锁，因为没有任何一方读写它的数据。Unix 上为 `fork` 记录持有进程号的逻辑在 Windows 上无害，保留不动。

## 私有性

- **判定规则**　对象满足以下全部条件才算"只属于当前用户"：
  - 属主 SID 等于当前令牌的用户 SID。
  - DACL 存在（空 DACL 拒绝）。
  - 每条非"仅继承"的允许项若含写入类权限，其受托人只能是当前用户、`SYSTEM`（S-1-5-18）或 `BUILTIN\Administrators`（S-1-5-32-544）。写入类权限包括：写数据或添加文件、追加或添加子目录、写 EA、写属性、删除子项、`DELETE`、`WRITE_DAC`、`WRITE_OWNER`、`GENERIC_WRITE`、`GENERIC_ALL`、`MAXIMUM_ALLOWED`。
  - "仅继承"的项忽略，因为 Ito 创建的子对象一律带受保护 DACL，不继承。
  - 拒绝项忽略。
  - 回调项、条件项、对象项等其他类型一律拒绝。
  - 完整性标签低于 Medium 时拒绝。
  - 只检查写入类权限，与 Unix 只看 `022` 一致。
- **新建对象**　目录与文件在 `NtCreateFile` 时直接带入受保护 DACL，创建后没有窗口期：当前用户、`SYSTEM`、Administrators 完全控制，可被子对象继承，并阻断父级继承。这对应 Unix 的 `0700` 与 `0600`。
- **检查范围**　根、容器、容器内各级目录与文件逐个检查，与 Unix 相同。祖先目录不检查私有性，只检查重解析点和 `.ito-owner`。
- **句柄继承**　打开时不设 `OBJ_INHERIT` 或 `bInheritHandle`。锁放开后，继承的句柄仍可能有效。[独立进程测试](../../../tests/platform/windows/locks/inheritance.rs)核对数据库、锁和载荷文件句柄均不传给子进程。
