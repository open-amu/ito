# 宿主接口

让应用只说“要什么”，由受管配置负责做到。应用保存自己的任务编号，Ito 负责受理和重试。默认用系统解析跟踪器域名。Kotlin SDK 和后台程序都建在这一层上，所以要先改好它。

细节分五页：[调用与规定](host-interface/calls.md)、[保存的文件](host-interface/saved-files.md)、[受阻之后](host-interface/unblocking.md)、[重新打开](host-interface/reopening.md)、[找到对端](host-interface/network.md)。手机上的编译和目录问题见[移动端引擎](mobile-engine.md)。

## 目标

- 添加任务只调用一次，一次存盘，同时带上要下载的文件。应用崩溃后用同一个编号再调一次，不会重复添加。
- 应用不用保存请求编号、控制版本和订阅游标，也不用处理短暂的 `Busy`。
- 能看到种子的标题、文件名和每个文件的进度。
- 下载的文件用正常的名字保存，能用任何播放器打开。任务停住时，应用总有办法让它继续，或放开文件。
- 常见的跟踪器和加密来源开箱可用，不要求应用先写域名解析和密钥库。
- 跟踪器失效时还能通过 DHT 和 PEX 找到对端。应用要求了不支持的能力时，会得到明确的错误。
- 接口的对象可以直接导出给 Kotlin 和 Swift，中间不需要转发类型。
- 重新打开后，没下载过的任务马上可用，已下载的内容只受磁盘和哈希速度限制。

## 不做什么

- 不在 Kotlin、Swift 或 `ito-ffi` 里补重试、日志或缓存。缺的能力改在负责它的那一层。
- 不为每个缺口单独加一个方法。
- 不保留旧接口。Ito 还没有发布过版本。
- 不改现有的[保证](../overview/guarantees.md)：重新打开后仍然逐片核对，没有退出证明仍然不放开文件。
- 种子里的名字不经清理，不能用在磁盘上。
- 保持自行装配宿主的借用读取和 `copy_to` 入口。跨线程交付用的 `copy_to_unless_cancelled` 还要接收关停信号，在数据库复查后和续期一起检查，见[决定](../../.agent/decisions/managed-waits.md)。
- 不包括磁力链接下载和代理。监听、uTP、IPv6 和端口映射[单独计划](listening-and-ipv6.md)，[会话、排队和做种](sessions-and-seeding.md)、[任务管理](task-management.md)也是。

## 步骤

按[路线图](roadmap.md)的大步骤合并，每个勾选项分别验证。新词先进[命名规则](../../.agent/rules/naming.md)的术语表，再写代码。

先修两个底层问题，再扩大退出证明的平台范围。

- [x] **复检速度。** 连续超出文件末尾的片按段核对路径，已有的片不再重写，每轮预算约 10 毫秒。门面接口和数据库格式不变，见[复检](host-interface/reopening.md#复检)。
- [x] **重新挂载后核实旧进程是否退出。** 确认旧进程丢锁后仍在时返回 `Busy`，受管配置短暂重试。能直接核实退出时，设备编号改变不影响证明。[数据库升到第 16 版](../design/storage.md#升级)，见[退出证明](host-interface/reopening.md#退出证明)。
- [x] **启用 Linux x64 的退出证明。** Linux arm64 和 x64 在[容器重启](host-interface/reopening.md#容器重启)后都可以用锁和磁盘记录核实旧写者退出。
  - [x] **Linux x64 验收。** 在 XFS、ext4 和 Btrfs 上通过[强行结束、丢锁、重新挂载和换容器恢复检查](../../.agent/evidence/linux-exit-proof.md#linux-x64-ci)。
- [x] **核实 Windows 上的持有者。** 按本机进程编号、创建时间和退出信号判断。用[独立格式的锁记录](../design/storage.md#windows-进程寿命锁记录)核对卷、文件和存储历史。
- [x] **启用 Windows 11 x64 的退出证明。** 在本地 NTFS 上完成[交接、句柄继承、丢锁和重新挂载验收](host-interface/reopening.md#windows-11-x64)。

再改接口，按顺序做。与其他计划怎样交错见[路线图](roadmap.md#先后顺序)。

- [x] **对象归应用持有。** [受管配置、客户端、订阅和读者](../guides/embedding.md)都能跨线程共享，实例方法用 `&self`。订阅交付自有的列表更新。另一线程可以调用 `cancel` 中断拉取或读取。[备份](../design/storage.md#备份和还原)用单独的只读连接，普通读取不用等它。配置用 `shutdown` 关停，在同一时限内等待普通读取和备份结束。
- [x] **Ito 处理短暂的忙和续期。** [等待预算](host-interface/calls.md#改变任务)覆盖复检途中暂停后立刻继续的等待。成功读取会延长读租约，空闲的读者让出文件，再读时重新取得租约。
  - [x] 多个会话关闭时共用一个文件排空名额，归还时唤醒等待的写者。[验证并发关闭](../../.agent/evidence/drain-wakeups.md)后，已删除 Windows 的错峰重试。
- [x] **订阅管理自己的位置。** [配置订阅](../design/subscriptions.md)负责视图、游标、确认和重新取快照。
- [x] **标题、文件名和单个文件的进度。** 名字从种子里取出，清理并限制长度，见[标题和文件名](host-interface/calls.md#标题和文件名)。
- [x] **用正常的名字保存文件。** 单文件种子直接放在保存目录里，多文件种子保留自己的文件夹，内部文件隐藏起来。用户改名后仍能认出，见[保存的文件](host-interface/saved-files.md)。
- [x] **一次提交的 `add`。** [请求约定](../../.agent/rules/behaviour.md#requests)接受应用任务编号，首次选集和运行意图只用一条创建回执。见[添加任务](host-interface/calls.md#添加任务)。
- [x] **默认的域名解析和密钥库。** 使用系统提供的能力，可以更换密钥，见[默认能力](host-interface/calls.md#默认能力)。
- [x] **错误和引擎信息。** [`error.action()`](../reference/errors-and-limits.md#受管配置出错时) 给出建议，`info()` 列出支持的联网能力。`configure_network` 不再忽略不支持的能力，见[告诉应用](host-interface/network.md#告诉应用)。能读回已保存的联网设置，也能限制每个用户的任务数。
- [x] **受阻后能解开。** 应用可以请求重新核实旧程序、清点原地还原的配置，也可以主动核对任务并补回缺失文件。证据不足时仍保留占用或冻结，见[受阻之后](host-interface/unblocking.md)。
- [x] **PEX 和 DHT。** 八个任务共用一套 DHT 服务，应用只打开开关，见[找到对端](host-interface/network.md)。
- [x] **纯 v2 种子能找到对端。** 公告、DHT 查询和握手[使用同一个标识](host-interface/network.md#pex-和纯-v2-种子)。
- [x] **跨语言导出。** `ito-profile` 可选 `bindings` 开关，`ito-ffi` 只负责转出和打包。[已标记的方法](../../.agent/map/bindings.md)生成 Kotlin、Swift 并实际编译。[Kotlin 接口](kotlin-sdk/api.md)仍属单独的 SDK 计划。

每一步在同一次改动里更新[接入宿主](../guides/embedding.md)、示例程序和受影响的说明页。

## 完成标准

| 条件 | 怎样证明 |
|---|---|
| 同一订阅或读者上并发等待返回 `Busy`。取消只中断自己的等待。配置关停后，旧对象不妨碍重开 | [编译期约束](../../crates/ito-profile/tests/host.rs)、[订阅](../../crates/ito-profile/src/subscription/tests.rs)、[同片双读者](../../crates/ito-profile/src/playback/tests/completion/cancellation.rs)和[重开](../../tests/contracts/libtorrent/profile/reader.rs)测试 |
| 备份期间可以查询、拉取、确认、播放和取消。关停超时仍持锁，备份结束后可正常关停并重开 | [在发布前停住备份](../../crates/ito-profile/src/playback/tests/completion/cancellation/backup.rs)，核对读取、取消和还原结果，验证[超时后重试](../../adapters/ito-sqlite/src/shutdown/tests.rs) |
| 并发确认网络策略以最后一次提交为准，同时关停各有时限 | 阻止[发布策略](../../crates/ito-profile/src/profile/network/tests.rs)或[完成关停](../../crates/ito-profile/src/profile/tests.rs)，核对并发结果 |
| 示例程序里没有重试循环、请求编号、游标和确认 | 示例随原生检查编译和运行 |
| 在 `add` 的每个提交点强行结束，用同一编号重试后只有一个任务，选集也正确 | [提交前后强退](../../tests/faults/profile/add.rs)和[逐处取消写入](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/atomic.rs) |
| 同一编号换了内容或文件时报冲突，不改动已有任务 | 契约测试 |
| 连续读取超过 30 秒不用重开读者，空闲的读者不妨碍移除 | 受控时钟 |
| 名字含 `../`、保留名、超长、重名或旧编码时，三个平台都能保存，不写到目录外面，也不覆盖已有文件 | 契约测试，三个平台得到相同的名字 |
| 用户改名后仍能播放。改名后的做种待[只读会话](sessions-and-seeding/seeding.md)接入后验证。移走时说明缺哪个文件，放回后恢复。删除后可以重新下载 | [三处强退后各重开两次](../../tests/faults/profile/recheck.rs)，[同名文件保留](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/missing.rs) |
| 慢订阅者、游标过期和重新授权之后，应用看到的列表仍与数据库一致 | [分段期间的提交和撤权](../../tests/contracts/watch/wake/pages.rs)、[强退后重开](../../tests/faults/profile/subscription.rs)和[过期后重取](../../crates/ito-profile/src/subscription/tests/replay.rs)，对应[场景 T08](../../.agent/rules/behaviour.md) |
| 域名解析卡住时，关闭、移除和其他任务不受影响 | [卡住两次查询并跨重开核实名额](../../crates/ito-profile/src/resolver/tests.rs)和[并发移除](../../crates/ito-profile/src/resolver/tests/managed.rs) |
| 旧持锁者确实退出后才接受确认。缺证时保留占用和还原屏障 | [真实子进程存活、强退和迟到确认](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/review.rs)，[还原中断](../../tests/faults/profile/restore.rs) |
| 没下载过的 8 GiB 任务，重新打开后 1 秒内结束复检 | 隔离环境里测量，记录平台和提交 |
| 损坏、截断和事后补进的片，新旧复检得到相同的结果 | 契约测试，比较封存的结果 |
| 外接盘换了设备编号后，强行结束过的任务能恢复 | 故障测试，先确认它在旧代码上失败 |
| 能查到旧进程还活着但已经丢锁时，打开返回 `Busy`，记录不变 | 子进程关闭锁描述符，杀死它后再打开 |
| Windows 上旧句柄在卷拆下再接上后不能写。首次封存前被强行结束的任务能恢复 | 普通用户运行 Ito，管理员只操作[新建的 VHDX](../platforms/windows.md#重新挂载检查)。核对打开和还原受阻、杀死后接手、再次打开 |
| 容器被强行结束后重新启动，首次封存前的任务能恢复。旧容器还活着时返回 `Busy` | 两个进程编号命名空间，三种文件系统，另用真实容器各测一次 |
| 要求不支持的能力时返回错误，原有设置不变 | [逐项检查 15 项能力](../../crates/ito-profile/tests/host.rs)，[强退两次后核对已保存设置](../../tests/faults/profile/network.rs)，[核对每位用户的任务上限](../../tests/faults/profile/quota.rs) |
| 没有跟踪器的公开种子能下载，私有种子不产生 DHT 和 PEX 流量 | 隔离的 Linux 网络 |
| 八个任务共用一套 DHT。它出错时，已有连接不断开 | 隔离网络里计数套接字，中途让引导节点失效 |
| 一次运行里先后添加九个以上公开种子，都能用 DHT | 契约测试 |
| 导出的 Kotlin 和 Swift 代码能编译，`ito-ffi` 里没有转发方法 | 构建检查 |

## 当前状态

[复检提速](../../.agent/evidence/engine-recheck.md)已完成。[换容器接手未封存任务](host-interface/reopening.md#容器重启)已在 Linux arm64 的 Btrfs 和 Linux x64 的三种文件系统上验证。Windows 11 x64 在本地 NTFS 上的[实测范围](../../.agent/evidence/windows-exit-proof.md)单独记录。公开种子还能通过[共用的 DHT 和 PEX](host-interface/network.md)找人。

应用可以跨线程共享配置、客户端、订阅、播放读者和[导出请求](../design/export-and-delete.md)。Ito 负责在时限内重试短暂的拒绝，空闲后再读时重新核对权限和文件。配置订阅从完整列表开始，每次拉取都确认上一份更新。[应用提交任务](../guides/embedding.md#提交操作)时指定最初的选集，暂停、继续、改选和移除可以按目标状态重复调用。[主动复检](host-interface/unblocking.md#主动重新核对)保留运行或暂停意图。

2026-12-29 完成可行性研究后，维护者确定了以下四项安排。

1. 任务编号由应用自己起。请求编号由 Ito 内部管理。
2. 默认使用系统的域名解析。
3. 任务移除并放开文件后仍保留标题，不保留文件名。
4. 从受管配置里删掉 `supply_metainfo`。它只服务旧格式的任务。

2026-12-30 又确定：下载的文件用正常的名字保存。UniFFI 0.33.0 已能从受管配置生成代码。订阅、任务视图、播放、备份、导出副本和删除确认等仍只在 Rust 提供。
