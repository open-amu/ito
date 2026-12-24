# E5 公开能力证据清点

**核对日期**　2026-12-24。检查对象为 [PR #21](https://github.com/open-amu/ito/pull/21) 的 `49b08f4`，合并提交 `59e7b6a` 与它的源码树一致。表内行号以该版本为准。

**范围**　从[宿主入口](../crates/ito-runtime/src/lib.rs#L17)、[驱动入口](../drivers/ito-libtorrent/src/lib.rs#L11)和[实际网络回读](../drivers/ito-libtorrent/src/backend/transfer/network/measurement.rs#L45)追到单机 BT 引擎的可观察行为。按故障场景分行。同一用例可覆盖多项，计数不代表通过率。未接入的 HTTP 下载驱动、SDK、远程管理、跨节点接管与 T14、T15 不计入。分段复检仅有实验记录，生产按完整复检核对。

**结论**　共 81 个核对项。20 项在表列宿主、驱动或隔离网场景下证据齐备，3 项仅有系统密钥库的进程级证据，56 项存在缺口，2 项未开放。暂不勾选 E5，建议优先补齐以下记录。

1. 在未完成读取、撤权、改选和坏片隔离时强杀进程。新会话须重验并重新取权，旧回复不得唤醒新窗口，旧句柄不得越过排空屏障。
2. 在完整做种、上传故障与网络撤权后中断。检查重启时发送量、旧授权失效、分享累计量及端口归还，再按协议分别重新授权。
3. 对创建丢答、控制查询、还原核实、关闭中断和订阅续接，将宿主用例与真实写者联跑。单独核对缺驱动构建保留占用、装回原驱动后继续清点。

## 如何核对

- 每行只判定写明的场景。「齐备」要求正例、失败或拒绝、独立进程强杀后恢复都有记录。涉及写者的行为还须核到真实 libtorrent。只覆盖组件、替身或其他平台的情况单独注明。缺证表示尚无相应记录，不推断运行时会失败。
- [统一检查](../tools/check.sh)的 `./tools/check.sh` 覆盖两个 Rust 工作区，`./tools/check.sh native` 覆盖真实驱动、C ABI 和原生契约。本轮 macOS arm64 日志中，普通检查通过 1,133 项 Rust 测试，原生检查通过 283 项 Rust 测试和 15 项 CTest。其中离线驱动契约 91 项、真实对端契约 27 项，均已计入原生检查。
- [本轮 CI](https://github.com/open-amu/ito/actions/runs/51513081425) 中的 [Linux Debug](https://github.com/open-amu/ito/actions/runs/51513081425/job/159199004815) 与 [Release](https://github.com/open-amu/ito/actions/runs/51513081425/job/159199004778) 分别执行 `./tools/check.sh network wan` 与加 `--release` 的同一命令。两份归档各通过无整形 19/19、整形 1/1。四次均复检 65,536 字节，续下 196,608 字节，独立对端验收上传 262,144 字节。撤权验证见[物理回读](../tests/contracts/libtorrent_peer/wan.rs#L163)与[远端断连](../tests/contracts/libtorrent_peer/wan.rs#L261)。隔离网络记录不用于 B01 吞吐判定。
- 平台探针只核对相应后端。本次 CI 按变更范围跳过了独立平台矩阵。下文标为历史的结果均未在本次重跑。

## 宿主、存储与文件归属

「实驱」表示真实 libtorrent，「替身」表示可控驱动或模拟的外部写者。[提交后自行退出](../tests/faults/lost_reply.rs#L41)与正常关闭后重开均不计为强杀。

### 本地命令与 SQLite

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
|---|---|---|---|---|
| 建库、独占、关闭与清洁标记 | [持久性设置](../adapters/ito-sqlite/src/open/tests/files.rs#L9)、[关停释放锁](../adapters/ito-sqlite/src/commit/tests.rs#L99) | [缺库与孤立文件](../adapters/ito-sqlite/src/open/tests/files.rs#L34)、[实驱关闭失败](../tests/contracts/libtorrent/checkpoint/shutdown.rs#L180) | [派发中强杀后标脏](../tests/faults/shutdown.rs#L201)，[实驱强杀后核对未清洁标记](../tests/faults/checkpoint.rs#L226) | 齐备 |
| 旧库迁移与升级前备份 | [升级并保留旧库](../adapters/ito-sqlite/src/open/tests/upgrades.rs#L22) | [迁移失败回滚](../adapters/ito-sqlite/src/open/tests/upgrades/v10.rs#L69) | 缺迁移中强杀 | 缺重启 |
| 在线备份、换代还原 | [还原含 WAL 的副本](../adapters/ito-sqlite/src/open/tests/restore.rs#L10) | [旧授权无法激活](../adapters/ito-sqlite/src/open/tests/restore.rs#L89)、[旧命令失效](../tests/contracts/restore.rs#L70) | 缺备份发布或激活中强杀 | 缺重启 |
| 授权、撤权、请求窗口 | [重新授权重放](../tests/contracts/authority.rs#L63) | [提交复核撤权与过期](../tests/contracts/commit.rs#L36)、[时钟倒退](../tests/contracts/authority.rs#L138) | [沿用原授权与窗口](../tests/faults/restart.rs#L31)用替身，缺撤权后强杀 | 缺实驱和重启 |
| 身份预留、预留上限与占用配额 | [并发分配](../tests/contracts/allocation.rs#L36)、[降低上限后重放](../tests/contracts/allocation/limits.rs#L80) | [并发超额](../tests/contracts/allocation/limits.rs#L114)、[提交前降额](../tests/contracts/commit.rs#L128) | [未提交预留](../tests/contracts/allocation.rs#L92)仅重开 | 缺重启 |
| `submit` 创建、去重与原子提交 | [并发同键只提交一次](../tests/contracts/acceptance.rs#L12) | [同键异参](../tests/contracts/acceptance.rs#L57)、[磁盘满回滚](../adapters/ito-sqlite/src/commit/tests/completion.rs#L6) | [创建与移除原回执重放](../tests/faults/restart.rs#L31)用替身 | 缺实驱 |
| `receipt` 与 `task` 按主体查询 | [各自取回回执](../tests/contracts/authority.rs#L15)、[实驱查询任务](../tests/contracts/libtorrent/control.rs#L71) | [撤权后拒绝两类查询](../tests/contracts/authority.rs#L63) | [提交前后查询回执和任务](../tests/faults/managed/sources.rs#L18)仅宿主，[实驱恢复任务](../tests/faults/checkpoint.rs#L183) | 缺实驱 |
| 暂停、继续、移除的版本与回执 | [原命令重放](../tests/contracts/intent.rs#L27) | [同版本竞争](../tests/contracts/intent.rs#L79)、[事件失败回滚](../tests/contracts/intent.rs#L156) | [替身重放移除](../tests/faults/managed.rs#L66)，缺强杀后重放暂停、继续回执 | 缺实驱和重启 |

### 派发、控制与恢复

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
|---|---|---|---|---|
| 受管创建成功后的 `dispatch_files` 绑定与换代 | [实驱创建并交付](../tests/contracts/libtorrent/sources.rs#L42) | [实驱超限拒绝可追查](../tests/contracts/libtorrent/admission.rs#L23) | [实驱换代保留原文件组](../tests/faults/checkpoint.rs#L196) | 齐备 |
| 普通 `dispatch` 与合成占用释放 | [替身只派发一次](../tests/contracts/delivery.rs#L65) | [移除先到禁止派发](../tests/faults/restart/outcomes.rs#L14)、[释放失败保留占用](../tests/contracts/recovery/release.rs#L7) | [替身创建中移除、清点后复用](../tests/faults/restart.rs#L31) | 缺实驱 |
| 创建应答丢失、待清点、再唤醒与迟到证据 | [替身凭未执行证明重试](../tests/faults/restart/outcomes.rs#L70) | [旧会话隔离](../tests/contracts/delivery/notifications.rs#L15)、[错票不能退役](../tests/contracts/delivery/tickets.rs#L115) | [替身派发前强杀](../tests/faults/restart/outcomes.rs#L127)、[受管写者存活](../tests/faults/managed.rs#L66)，缺实驱丢答清点 | 缺实驱 |
| 多写者、历史绑定与冲突隔离 | [每位写者独立确认暂停](../tests/contracts/control/pause.rs#L25)、[逐一停写](../tests/contracts/control/conflicts.rs#L10) | [迟到写者阻止后继重派](../tests/contracts/recovery/late_writer.rs#L42) | [历史写者与未决停写](../tests/contracts/recovery/late_writer.rs#L47)仅替身重开 | 缺实驱和重启 |
| 实驱暂停、继续与执行状态 | [元数据未到也能控制](../tests/contracts/libtorrent_peer.rs#L259)、[下载中暂停再继续](../tests/contracts/libtorrent_peer/transfer.rs#L141) | [暂停封锁写入](../tests/contracts/libtorrent/control.rs#L71)、[未交付的授权仅能核查](../tests/contracts/libtorrent/control.rs#L178) | [暂停后重验再继续](../tests/faults/checkpoint.rs#L183)、[保持运行意图](../tests/faults/checkpoint.rs#L226) | 齐备 |
| 控制通知与 `retry_inspection` | [替身按原键恢复核查](../tests/contracts/control/commit.rs#L76) | [错键与重复通知](../tests/contracts/control/notifications.rs#L16)、[核查失败仍可查询](../tests/contracts/control/commit.rs#L153) | 缺两次写入失败后强杀 | 缺实驱和重启 |
| 实驱移除、分页停写、排空再释放 | [网络授权前移除](../tests/contracts/libtorrent_peer/transfer.rs#L146)、[停写后释放](../tests/contracts/libtorrent/pieces.rs#L33) | [错绑定及未收齐的页](../tests/contracts/libtorrent/stop.rs#L14) | [强杀收页宿主，实驱存活，从缺页续查并等最后一个句柄](../tests/contracts/libtorrent/stop/interrupted.rs#L135) | 齐备 |
| 分页恢复、提示与缺少原驱动 | [逐绑定报告下一步](../tests/contracts/control/recovery.rs#L154) | [错误预算耗尽保留游标](../tests/contracts/control/recovery.rs#L15) | [替身分页及缺驱动](../tests/faults/restart/page.rs#L12)仅重开 | 缺实驱和重启 |
| `verify_restore` 独立清点与解冻 | [替身清点备份后新增的写者](../tests/faults/restart/backup.rs#L11) | [不完整清点保持冻结](../tests/contracts/recovery/phases.rs#L12)、[并发命令使清点过期](../tests/contracts/recovery.rs#L126) | 缺清点或解冻中强杀 | 缺实驱和重启 |

### 受管根、租约与来源

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
|---|---|---|---|---|
| 注册受管根与跨进程独占 | [并发注册唯一获胜](../tests/platform/roots/registration.rs#L19) | [祖先与后代冲突](../tests/platform/roots/registration.rs#L55)、[符号链接](../tests/platform/roots/registration.rs#L83) | [宿主强杀后存活写者继续排他](../tests/platform/survivor.rs#L40)为独立文件进程，[实驱重开原根](../tests/faults/checkpoint.rs#L183) | 齐备 |
| 整组预留、对象身份与边界文件 | [辅助文件一并预留](../tests/contracts/files/admission.rs#L102)、[实驱边界读写](../tests/contracts/libtorrent/pieces.rs#L33) | [整组回滚](../tests/contracts/files/admission.rs#L52)、[实驱拒绝硬链接](../tests/contracts/libtorrent/checkpoint/running.rs#L71) | [实驱反复强杀后保留占用、拒绝篡改](../tests/faults/checkpoint.rs#L216) | 齐备 |
| `Files::reader` 普通读租约 | [替身停写后等全部读者关闭](../tests/contracts/files/leases.rs#L11) | [过期或撤权拒读](../tests/contracts/files/leases.rs#L60) | 缺持有普通读租约时强杀 | 缺实驱和重启 |
| 来源随创建封存、补录与释放 | [实驱派发使用测试保管库](../tests/contracts/libtorrent/sources.rs#L42)、[补录保留原回执](../tests/contracts/files/credentials/metadata.rs#L45) | [缺密钥](../tests/contracts/files/credentials.rs#L267)、[补录越权](../tests/contracts/files/credentials/metadata/authority.rs#L11)、[释放回滚](../tests/contracts/files/sources/release.rs#L106) | [封存](../tests/faults/managed/sources.rs#L18)、[补录](../tests/faults/managed/sources.rs#L141)、[释放](../tests/faults/managed/sources.rs#L98)仅宿主与测试保管库。[WAN 重新读取封存来源](../tests/contracts/libtorrent_peer/wan.rs#L216)使用固定测试密钥，缺系统密钥库与补录联测 | 缺实驱 |
| 生产保管库与密钥轮换 | [仅存密文](../tests/contracts/files/credentials.rs#L92)、[轮换后可读](../tests/contracts/files/credentials.rs#L146) | [错误身份或密钥](../tests/contracts/files/credentials.rs#L216) | 使用内存密钥，缺轮换中强杀 | 缺实驱和重启 |

### 订阅、调度与关停

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
|---|---|---|---|---|
| 快照分页、水位、订阅与重放去重 | [跨页写入后补齐后缀](../tests/contracts/watch.rs#L55)、[实驱拒绝改选后的投影与重放](../tests/contracts/libtorrent/control.rs#L71) | [过滤条件变化或缺口](../tests/contracts/watch.rs#L196)、[撤权失效](../tests/contracts/watch/access.rs#L7) | [旧游标恢复后两次应用同批，与重建结果一致](../tests/faults/managed.rs#L66)用替身 | 缺实驱 |
| 分区发现与事件裁剪 | [分区含墓碑](../tests/contracts/watch/partitions.rs#L11)、[按字节裁剪](../tests/contracts/watch/retention.rs#L8) | [空区间与逆序区间](../tests/contracts/watch/partitions.rs#L142)、[裁剪失败回滚](../tests/contracts/watch/retention.rs#L144) | 缺强杀后复核裁剪水位与分区游标 | 缺重启 |
| 确认、取消、慢消费者与进度采样 | [取消归还容量](../tests/contracts/watch/limits.rs#L65)、[按任务合并进度](../tests/contracts/watch/sample.rs#L7) | [未确认超限断开](../tests/contracts/watch/limits.rs#L6)、[等待中撤权](../tests/contracts/watch/wake.rs#L143) | 缺强杀后从已确认游标续订并核对样本丢弃 | 缺重启 |
| `enqueue`、队列字节与槽位、实例隔离和停止预留 | [应答占槽至交接](../tests/contracts/limits.rs#L68)、[饱和时移除停写](../tests/contracts/limits/stops.rs#L87) | [字节先耗尽](../tests/contracts/limits.rs#L108)、[单实例阻塞](../tests/contracts/limits/instances.rs#L37) | 缺饱和期间强杀及积压命令核对 | 缺实驱和重启 |
| 通用 `Shutdown` 与超时重试 | [封存水位并保留运行意图](../tests/faults/shutdown.rs#L79) | [超时重试](../tests/faults/shutdown.rs#L106)、[未关句柄保持脏标记](../tests/faults/shutdown.rs#L152) | [替身派发中强杀后清点](../tests/faults/shutdown.rs#L201)，缺关停中强杀 | 缺实驱和重启 |
| `ManagedShutdown` 最终落盘与停写凭证 | [实驱正常关闭并重开](../tests/faults/checkpoint.rs#L237) | [实驱关闭失败不发凭证](../tests/contracts/libtorrent/checkpoint/shutdown.rs#L180)、[多写者超时重试用替身](../tests/contracts/selection/checkpoint/shutdown.rs#L23) | 正常关闭未强杀，缺最终落盘与清洁标记之间的中断 | 缺重启 |

## BT 会话、数据与分享

[真实对端契约](../tests/contracts/libtorrent_peer.rs#L4)包含检查点故障测试。[父进程](../tests/faults/checkpoint.rs#L92)在指定事件后[强杀子进程](../tests/faults/checkpoint/process.rs#L187)，再由[新进程](../tests/faults/checkpoint.rs#L155)加载同一目录和数据库。每次启动均由[父进程提供磁力链接](../tests/faults/checkpoint/session.rs#L23)。下表按各行限定的场景判定，正常关闭重开单独注明。

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
| --- | --- | --- | --- | --- |
| BT 会话建立与写入权交接 | [首次派发并绑定](../tests/faults/checkpoint/session.rs#L91) | [原写者存活时拒绝接管](../tests/faults/checkpoint/session.rs#L40) | [三种格式强杀](../tests/faults/checkpoint.rs#L183)后[换代并拒绝旧绑定](../tests/faults/checkpoint/session.rs#L110) | 齐备 |
| 从种子文件分离来源并注册 v1、v2、混合元数据 | [分离后仍按原哈希验片](../tests/contracts/libtorrent/sources.rs#L42) | [拒绝未分离的输入](../tests/contracts/libtorrent/sources.rs#L87) | [同进程关闭后重新注册](../tests/contracts/libtorrent/checkpoint/compatibility.rs#L73)，缺从种子文件强杀恢复 | 缺重启 |
| 磁力链接解析与注册 | [只向驱动传递精确主题](../tests/contracts/libtorrent/sources/magnet.rs#L103) | [拒绝原始来源参数](../tests/contracts/libtorrent/sources/magnet.rs#L130)和[畸形主题](../tests/contracts/libtorrent/sources/magnet.rs#L188) | 缺带来源参数的输入在强杀后重新分离和注册的证据 | 缺重启 |
| 从已知主题获取元数据，确认前禁止传输 | [取回清单且载荷为零](../tests/contracts/libtorrent_peer/transfer.rs#L48) | [对端无响应时保持等待且未写入](../tests/contracts/libtorrent_peer.rs#L259) | [已有检查点，重新绑定后再强杀](../tests/faults/checkpoint.rs#L196)，[重新获取清单和 v2 证明](../tests/faults/checkpoint/restart.rs#L28) | 齐备 |
| 文件槽数与选集容量 | [分别接受两个上限](../tests/contracts/libtorrent/admission.rs#L23) | [选集超限](../tests/contracts/libtorrent/admission.rs#L27)与[清单超限并回查拒绝](../tests/contracts/libtorrent/admission.rs#L50) | 缺容量边界下的强杀恢复 | 缺重启 |
| 选集确认与优先级读回 | [回读确认，尚未传输](../tests/contracts/libtorrent_peer/transfer.rs#L33) | [未选集拒绝传输](../tests/contracts/libtorrent_peer/transfer.rs#L28)，[丢通知后重新核对](../tests/contracts/libtorrent/control.rs#L9) | [继承原选集发出后强杀](../tests/faults/checkpoint.rs#L206)，[新驱动重新确认](../tests/faults/checkpoint/restart.rs#L58) | 齐备 |
| 暂停后改选与保留片重验 | [扩大选集并重验](../tests/contracts/libtorrent_peer/transfer/reselection.rs#L70)，[缩减后清除排除片](../tests/contracts/libtorrent/reselection.rs#L88) | [篡改片失效](../tests/contracts/libtorrent/reselection.rs#L128)，[暂存失败保留旧选集并允许重试](../tests/contracts/libtorrent/reselection.rs#L173) | [改选途中强杀](../bench/network/recheck/interruption.rs#L106)后[用 Offline 检查冻结、旧字节及占用](../bench/network/recheck/interruption.rs#L132)，缺新驱动完成改选 | 缺重启 |
| 离线整片提交与验片 | [v1 跨文件边界写入](../tests/contracts/libtorrent/pieces.rs#L33) | [v2 坏叶拒绝后重试](../tests/contracts/libtorrent/formats.rs#L103)，[混合种子拒绝非零填充](../tests/contracts/libtorrent/formats.rs#L131) | [同进程重建已验证叶](../tests/contracts/libtorrent/checkpoint.rs#L235)，缺离线提交后的强杀恢复 | 缺重启 |
| 三种格式按选集受管下载 | [暂停、续传并核对文件与持片](../tests/contracts/libtorrent_peer/transfer.rs#L108) | [暂停后拒绝启动](../tests/contracts/libtorrent_peer/transfer.rs#L102)，[告警丢失时中断传输](../tests/contracts/libtorrent_peer/transfer.rs#L153) | [强杀后重验，截断或篡改时补下](../tests/faults/checkpoint.rs#L183)，[核对流量与完成范围](../tests/faults/checkpoint/finish.rs#L47) | 齐备 |
| 加密多源下载与断源接续 | [八源无需宿主调用 `pump` 即可完成](../tests/contracts/libtorrent_peer/swarm/burst.rs#L45) | [移除第一源](../tests/faults/checkpoint.rs#L119)，[损坏片须由存活源补下](../tests/faults/checkpoint.rs#L249) | [双源下载进程被强杀后仅第二源接续三种格式](../tests/faults/checkpoint.rs#L242) | 齐备 |
| 已确认选集的范围播放 | [定位、切片与字节核验](../tests/contracts/libtorrent_peer/transfer/playback.rs#L136) | [拒绝错误绑定、选集或片号](../tests/contracts/libtorrent/playback.rs#L120) | [暂停封存后强杀](../tests/faults/checkpoint.rs#L183)，续传完成后[新建读者并核对选中文件](../tests/faults/checkpoint/finish.rs#L127) | 齐备 |
| 多读者等待、取消与容量 | [取消一方不影响另一方等待](../tests/contracts/libtorrent_peer/transfer/playback.rs#L99) | [第九片等待](../tests/contracts/libtorrent/playback/limits.rs#L19)，[字节上限](../tests/contracts/libtorrent/playback/limits.rs#L45)，[改选作废旧请求](../tests/contracts/libtorrent/playback.rs#L257) | 缺未完成请求时强杀并核对新读者不会收到旧回复 | 缺重启 |
| 播放热读与轻量收取 | [复用读回并逐次收取](../tests/contracts/libtorrent/playback.rs#L40) | [丢告警后重新核对](../tests/contracts/libtorrent/playback.rs#L73)，[暂停查询后仍报告丢失的读取](../tests/contracts/libtorrent/playback.rs#L97) | 缺轻量收取途中强杀后的授权与旧回复隔离证据 | 缺重启 |
| 播放发现坏片后隔离与修复 | [其余读写继续，暂停后重验](../tests/contracts/libtorrent/playback/recheck.rs#L44) | [拒绝被改动的 v2 叶](../tests/contracts/libtorrent/playback/visibility.rs#L94)，[从完成记录排除疑片](../tests/contracts/libtorrent/checkpoint.rs#L324) | 缺已读出故障且尚未修复时的强杀恢复 | 缺重启 |
| 暂停检查点 | [重复采集一致](../tests/faults/checkpoint/capture.rs#L58) | [拒绝历史、绑定或文件不符的采集](../tests/contracts/libtorrent/checkpoint.rs#L92) | [三种格式保存后强杀并重新验片](../tests/faults/checkpoint.rs#L183) | 齐备 |
| 运行中周期检查点 | [不暂停且保留读请求](../tests/contracts/libtorrent/checkpoint/running.rs#L19) | [文件出现外部硬链接时拒绝刷新](../tests/contracts/libtorrent/checkpoint/running.rs#L71) | [保存后强杀，贯穿重验保留运行意图并完成](../tests/faults/checkpoint.rs#L226) | 齐备 |
| 检查点候选重验与再次中断 | [核对重验字节且禁止提前传输](../tests/faults/checkpoint/restart.rs#L159) | [坏片、短读均视为缺失](../tests/contracts/libtorrent/checkpoint.rs#L277) | [提交后和验片后连续强杀，保留原检查点并拒绝变更字节](../tests/faults/checkpoint.rs#L216) | 齐备 |
| 检查点格式不兼容时重验 | [恢复未登记的有效字节](../tests/contracts/libtorrent/checkpoint/compatibility.rs#L131) | [拒绝损坏的候选片](../tests/contracts/libtorrent/checkpoint/compatibility.rs#L161)，[跳过选集无关片](../tests/contracts/libtorrent/checkpoint/compatibility.rs#L169) | [同进程关闭重开](../tests/contracts/libtorrent/checkpoint/compatibility.rs#L63)，缺跨进程强杀恢复 | 缺重启 |
| 下载中分享、计时与分享率 | [显式许可后开启分享](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L33) | [拒绝旧授权](../tests/faults/checkpoint/sharing.rs#L58)，[分享率不确定时停止上传](../tests/faults/checkpoint/sharing.rs#L95) | [分别强杀和正常关停](../tests/faults/checkpoint.rs#L267)，[保留策略和上传量，累计时长仍为正，新会话计时归零且初始禁传](../tests/faults/checkpoint/sharing.rs#L68) | 齐备 |
| 完整做种与上传限制 | [加密上传并达到停止条件](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L69) | [拒绝明文](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L107)，[未选边界不得上传](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L164) | [同进程暂停后须重新授权](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L128)，缺完整做种中强杀再做种 | 缺重启 |
| 上传读取故障 | [重验并重新授权后恢复](../tests/contracts/libtorrent_peer/swarm/damage.rs#L20) | [坏读撤销授权](../tests/contracts/libtorrent_peer/swarm/damage.rs#L44)，[短读后可暂停和移除](../tests/contracts/libtorrent_peer/swarm/damage.rs#L96) | 缺上传故障发生后、重验前强杀恢复 | 缺重启 |
| 受控环回跟踪器发现 | [公告取得授权端口并创建会话](../tests/contracts/libtorrent_peer/swarm.rs#L144) | [未授权端口使整批无效](../tests/contracts/libtorrent_peer/swarm/tracker.rs#L168) | [强杀下载进程](../tests/faults/checkpoint.rs#L242)后[更换跟踪器，仅从存活源续传](../tests/contracts/libtorrent_peer/swarm.rs#L241) | 齐备 |
| 会话容量与槽位回收 | [八个会话关闭或释放后复用槽位](../native/ito-lt-sys/tests/slots.rs#L9) | [第九个预留失败，加载出错归还槽位](../native/ito-lt-sys/tests/reservation.rs#L7) | [同进程替换后重新传输](../bench/network/capacity/main.rs#L113)，缺满载强杀恢复 | 缺重启 |
| 原生磁盘回压与上传额度 | [写入限流后只唤醒一次](../native/ito-lt-sys/tests/native/disk/backpressure.hpp#L11) | [上传超额时拒绝，播放仍能读取](../native/ito-lt-sys/tests/native/disk/upload.hpp#L43) | 缺队列满载或上传额度耗尽时的强杀恢复 | 缺重启 |
| 原生桥 ABI 与库版本核验 | [C 布局及会话调用](../native/ito-lt-sys/tests/native/abi.c#L5)、[Rust 核验实际链接库](../native/ito-lt-sys/src/abi/tests.rs#L26) | [ABI 错配禁止调用](../native/ito-lt-sys/src/abi/tests.rs#L6)、[库版本异常拒绝开会话](../native/ito-lt-sys/tests/native/incompatible.cpp#L24) | 缺强杀后换用不兼容构建并拒绝恢复旧任务的验证 | 缺重启 |
| T13 无驱动构建与缺驱动查询 | [默认关闭原生特性](../tests/Cargo.toml#L12)、[两个工作区的普通检查](../tools/check.sh#L53) | [缺驱动时保留未决动作及占用](../tests/contracts/control/notifications.rs#L140) | [改选进程强杀](../bench/network/recheck/interruption.rs#L84)后[以 Offline 查询，核对旧字节和占用](../bench/network/recheck/interruption.rs#L127)。缺换成无驱动构建后再装回真实驱动的验证 | 缺跨构建恢复 |

## 网络与来源凭据

网络默认关闭。本轮隔离 WAN 在 Linux 实测，macOS [未编入这些用例](../tests/contracts/libtorrent_peer.rs#L18)。强杀点在[暂停并封存之后](../tests/contracts/libtorrent_peer/wan/crash.rs#L81)，父进程[强杀子进程](../tests/contracts/libtorrent_peer/wan/crash.rs#L21)再[换绑新驱动](../tests/contracts/libtorrent_peer/wan/profile.rs#L133)。这能验证换源续传，不能证明进程在授权中途或撤权后崩溃时的行为。WAN 使用[测试密钥库](../tests/contracts/libtorrent_peer/wan/profile.rs#L12)，系统凭据按平台单列。

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
|---|---|---|---|---|
| 全关启动、两阶段授权和多绑定屏障 | [仅下发批准的限额](../tests/contracts/libtorrent/network.rs#L120)、[等待第二个写者](../tests/contracts/libtorrent/network/group.rs#L33) | [拒绝伪造激活](../tests/contracts/libtorrent/network/interruption.rs#L119)、[宿主虚报能力](../tests/contracts/libtorrent/network/authority.rs#L80) | [准备或激活中强杀](../tests/faults/network/inspection.rs#L64)用驱动替身。[实驱只查不重发](../tests/contracts/libtorrent/network/restart.rs#L46)仅重开宿主 | 缺实驱强杀 |
| 计费、低电量、全局暂停和切网 | [解除条件后恢复策略](../crates/ito-domain/src/network/tests/eligibility.rs#L127)仅领域层 | [16 种组合](../crates/ito-domain/src/network/tests/eligibility.rs#L89)仅领域层，漫游无单独开关 | [提交后强杀](../tests/faults/network.rs#L41)仅核对计费条件和配置，缺带连接的切换及恢复 | 缺实驱 |
| 连接和上下行额度 | [实驱限速截断](../tests/contracts/libtorrent/network.rs#L151)、[原生连接上限](../native/ito-lt-sys/tests/native/transport.cpp#L58) | [非法限额](../native/ito-lt-sys/tests/native/transport.cpp#L28)。[跨绑定竞争](../tests/contracts/network/budget.rs#L32)用替身 | [同进程重开](../tests/contracts/libtorrent/network/restart.rs#L46)，缺强杀后额度回收 | 缺重启 |
| 公开 IPv4 TCP 暂停后续传，重启后另行授权上传 | WAN [续下、全文核对及对端验收上传](../tests/contracts/libtorrent_peer/wan.rs#L229) | [许可前零载荷](../tests/contracts/libtorrent_peer/wan/crash.rs#L57)、[撤权后断连](../tests/contracts/libtorrent_peer/wan.rs#L261) | WAN [强杀后复检四片，重新授权再续下十二片](../tests/contracts/libtorrent_peer/wan.rs#L216) | 齐备（隔离网） |
| 活跃路由撤权、旧授权失效和退役 | WAN [撤权前后物理回读](../tests/contracts/libtorrent_peer/wan.rs#L163) | [重放不能越过屏障](../tests/contracts/libtorrent/network/authority.rs#L41)、[无法证明撤权则退役](../native/ito-lt-sys/tests/native/transport/withdrawal.hpp#L53) | WAN [撤权后仅等远端断开](../tests/contracts/libtorrent_peer/wan.rs#L261)，缺随后强杀和旧授权复用检查 | 缺重启 |
| 磁链 tr、ws、x.pe 和元数据来源提取、净化 | [仅传精确主题](../tests/contracts/libtorrent/sources/magnet.rs#L103)、[三种元数据保留分片校验](../tests/contracts/libtorrent/sources.rs#L42) | [磁链字段超限](../tests/contracts/libtorrent/sources/magnet.rs#L224)、[歧义私有标志](../tests/contracts/libtorrent/sources/metainfo.rs#L112) | [补录前后强杀](../tests/faults/managed/sources.rs#L141)用[来源替身](../tests/src/sources.rs#L157)，缺实驱重新解析核对 | 缺实驱强杀 |
| 公开 HTTP 跟踪器与对端身份 | WAN [首轮公告](../tests/contracts/libtorrent_peer/wan/crash.rs#L72)、[公告与握手身份一致](../tests/contracts/libtorrent_peer/wan/tracker.rs#L116) | [未满足选集和两阶段授权不披露身份](../tests/contracts/libtorrent/network/trackers.rs#L79)、[静默时撤销请求](../tests/contracts/libtorrent_peer/wan/interruption.rs#L33) | WAN [整形组重启后再用 HTTP 换源](../tests/contracts/libtorrent_peer/wan.rs#L208)并[复核身份](../tests/contracts/libtorrent_peer/wan.rs#L231) | 齐备（隔离网） |
| 公开 UDP 跟踪器 | WAN [无整形组以 UDP 换源](../tests/contracts/libtorrent_peer/wan.rs#L208) | [漏掉首包后重试](../tests/contracts/libtorrent_peer/wan/interruption.rs#L84)、[拒绝未授权 UDP 来源](../tests/contracts/libtorrent/network/trackers.rs#L145) | [重启后才首次用 UDP](../tests/contracts/libtorrent_peer/wan.rs#L228)，缺此前已使用 UDP 的恢复 | 缺重启 |
| 公开 HTTPS 跟踪器 | WAN [平台信任、按站点取凭据并下载](../tests/contracts/libtorrent_peer/wan/tls.rs#L91) | [证书链、域名、有效期](../adapters/ito-tracker/src/tls/tests/platform.rs#L54)、[跨站和降级拒绝](../tools/native/wan_tls.py#L18) | [受理后正常关闭](../tests/contracts/libtorrent_peer/wan/tls.rs#L60)，缺强杀后重新校验和公告 | 缺重启 |
| 私有种子仅限站点 HTTPS | [核实私有元数据后取得站点身份](../tests/contracts/libtorrent/network/private.rs#L20) | [收窄到站点授权并撤销身份](../tests/contracts/libtorrent/network/private.rs#L50)、[拒绝公开注册](../tests/contracts/libtorrent/network/trackers.rs#L64) | 缺私有站点实收公告和强杀后重新授权，公开 HTTPS 用例不能代替 | 缺重启 |
| 地址过滤、候选上限与轮换 | [原生过滤边界](../tests/contracts/libtorrent/address.rs#L88)、[仅轮换空闲候选](../native/ito-lt-sys/tests/native/transport/rotation.hpp#L23) | [一项非法拒绝整批](../tests/contracts/libtorrent/network/trackers.rs#L125)、[混入非全局解析结果拒绝整站](../adapters/ito-tracker/src/tests.rs#L85) | 缺强杀后旧候选不重连和过滤表复核 | 缺重启 |
| IPv6 对端与 IPv4 跟踪器 | WAN [仅靠 peers6 下载并撤权](../tests/contracts/libtorrent_peer/wan/tracker_ipv6.rs#L11) | [未授权地址族被拒](../tests/contracts/libtorrent/network/trackers.rs#L139)、[双栈过滤](../native/ito-lt-sys/tests/native/transport/families.hpp#L45) | 缺强杀后单栈约束复核 | 缺重启 |
| 只读 DHT | WAN [IPv4、私网本机地址和 IPv6](../tests/contracts/libtorrent_peer/wan/discovery.rs#L120) | [私网引导节点拒绝](../drivers/ito-libtorrent/src/backend/discovery/tests.rs#L69)、[撤权后套接字释放](../tests/contracts/libtorrent_peer/wan/discovery.rs#L111) | 缺强杀后重新授权和重建查询 | 缺重启 |
| 只收线索的 PEX | WAN [IPv4 对端只介绍 IPv6 种源](../tests/contracts/libtorrent_peer/wan/pex.rs#L11) | [受地址族授权限制](../native/ito-lt-sys/tests/native/transport/pex_families.hpp#L22)、[换入不能重置冷却](../native/ito-lt-sys/tests/native/transport/pex.hpp#L118) | 缺强杀后旧线索不自动恢复的证据 | 缺重启 |
| 指定接口 TCP 监听、在途握手 | WAN [IPv4 和 IPv6 实际入站](../tests/contracts/libtorrent_peer/wan/inbound.rs#L183) | [端口占用](../tests/contracts/libtorrent_peer/wan/inbound/pending.rs#L68)、[慢握手计数及撤权](../tests/contracts/libtorrent_peer/wan/inbound/pending.rs#L8) | 缺强杀后重新绑定及复核授权 | 缺重启 |
| 已核实私有种子监听 | [指定端口可用](../drivers/ito-libtorrent/src/backend/listener/tests.rs#L116)仅驱动组件 | [不得发现，端口漂移则关闭](../drivers/ito-libtorrent/src/backend/listener/tests.rs#L132) | 缺私有种子实际握手及强杀后重新授权 | 缺实驱 |
| uTP 单独授权 | WAN [IPv4 和 IPv6 入站传输](../tests/contracts/libtorrent_peer/wan/inbound.rs#L192) | [撤权清空连接并重新绑定 UDP 端口](../tests/contracts/libtorrent_peer/wan/inbound.rs#L170) | 缺强杀后端口、授权复核，未见独立出站传输用例 | 缺重启 |
| 本地网络范围与本地发现 | WAN [唯一来源为本地通告](../tests/contracts/libtorrent_peer/wan/inbound.rs#L204) | [非本主题过滤及退组](../drivers/ito-libtorrent/src/backend/local/tests/isolated.rs#L21)、[未授权监听](../tests/contracts/libtorrent/network/trackers/registration.rs#L58) | 缺强杀后接口、旧候选和多播权限复核 | 缺重启 |
| 显式 NAT-PMP 网关 | WAN [无宿主轮询仍续租](../tests/contracts/libtorrent_peer/wan/gateway.rs#L164)、[等待两项删除](../tests/contracts/libtorrent_peer/wan/gateway.rs#L131) | [删除未确认禁止再授权](../tests/contracts/libtorrent_peer/wan/gateway/unconfirmed.rs#L11)、[本地排空不能替代网关确认](../tests/contracts/libtorrent_peer/wan/gateway/unconfirmed.rs#L59) | 网关状态不持久化，缺强杀后租期与端口复用核验 | 缺重启 |
| 本机 SOCKS5 代理 | WAN [HTTP 公告与 TCP 载荷经同一代理](../tests/contracts/libtorrent_peer/wan/proxy.rs#L96) | [代理拒绝后无直连](../native/ito-lt-sys/tests/native/transport/proxy.hpp#L141)、[撤权不能改直连](../tests/contracts/libtorrent/network/trackers/registration.rs#L7) | 缺强杀后重新验证代理及防绕行 | 缺重启 |
| 受控环回对等加密 | [加密种源和分享](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L69) | [明文请求零上传](../tests/contracts/libtorrent_peer/swarm/sharing.rs#L107) | [强杀后切换到存活种源](../tests/faults/checkpoint.rs#L242)、[损坏片重下](../tests/faults/checkpoint.rs#L249) | 齐备（仅环回） |

### 系统密钥库和未开放配置

| 能力 | 正例 | 失败与拒绝 | 重启恢复 | 结论 |
|---|---|---|---|---|
| macOS 独立钥匙串 | [显式建槽并封存](../adapters/ito-credentials/src/macos/tests.rs#L40) | [异库、异配置和异常长度](../adapters/ito-credentials/src/macos/tests.rs#L67) | [强杀写进程](../adapters/ito-credentials/src/macos/tests/process.rs#L82)后[验证旧密文并换钥](../adapters/ito-credentials/src/macos/tests.rs#L90) | 齐备（密钥库） |
| Linux Secret Service 与 Windows 当前用户 DPAPI | [独立系统探针](../adapters/ito-credentials/examples/system_store/probe.rs#L62) | [Linux 写锁超时](../adapters/ito-credentials/examples/system_store/linux.rs#L15)、[Windows 跨槽拒绝](../adapters/ito-credentials/src/windows/tests.rs#L83) | [强杀写进程后另起进程](../tools/network/store_desktop.py#L31)验证和换钥，见 [Linux](https://github.com/open-amu/ito/actions/runs/51176547868/job/158059839398) 和 [Windows](https://github.com/open-amu/ito/actions/runs/51176547868/job/158059839420) 历史作业 | 齐备（密钥库历史） |
| Android Keystore | [旧槽读取与换钥](../adapters/ito-credentials/android/tests/StoreProbe.java#L71) | [并发插入](../adapters/ito-credentials/android/tests/StoreProbe.java#L59)、[跨配置拒绝](../adapters/ito-credentials/android/tests/StoreProbe.java#L75) | [模拟器强停](../tools/network/store_android.py#L74)后核对原密钥槽，见[历史回执](https://github.com/open-amu/ito/actions/runs/51176547868/job/158059839461)，缺整机重启、备份迁移 | 齐备（密钥库进程级历史） |
| iOS 数据保护钥匙串 | [模拟器换钥并核对访问级别](../adapters/ito-credentials/examples/system_store/ios.rs#L6) | [重复建槽拒绝](../adapters/ito-credentials/examples/system_store/probe.rs#L76)，缺真机锁屏拒绝 | [模拟器终止并重启应用](../tools/network/store_ios.py#L45)，缺真机强杀记录 | 缺真机 |
| 公网仅凭磁链引导、强制对等加密和匿名模式 | [磁链字段提取](../tests/contracts/libtorrent/sources/magnet.rs#L103) | [仅核对已实现的传输能力](../drivers/ito-libtorrent/src/backend/transfer/network/measurement.rs#L45) | 无开放配置 | 未开放 |
| WebSeed 载荷、自动映射与 UPnP | [可提取 WebSeed 来源](../drivers/ito-libtorrent/src/sources/magnet.rs#L71) | [传输能力清单](../drivers/ito-libtorrent/src/backend/transfer/network/measurement.rs#L45)不含 WebSeed。网关仅显式 NAT-PMP | 无开放配置 | 未开放 |

公网跟踪器要求核实公开的 v1 或混合元数据并确认选集。[显式对端](../tests/contracts/libtorrent/sources/magnet.rs#L103)有提取和净化证据，未见单独凭 `x.pe` 直连的实驱记录。桌面首次监听、强制代理下的 HTTPS 校验及移动端本地发现须分别取证。隔离网记录的适用范围限于受控路由。
