# 错误与限制

本页前半部分解释错误的含义和该怎么做，后半部分列出全部上限。按现象查找见[故障排查](../guides/troubleshooting.md)。

**对应代码**　[StoreFailure](../../crates/ito-ports/src/store.rs)、[WorkerError](../../crates/ito-runtime/src/worker_error.rs)、[ServiceError](../../crates/ito-runtime/src/service_error.rs)、[DriverError](../../drivers/ito-libtorrent/src/backend/error.rs)

错误信息里没有文件路径、网址和数据库内容，可以放心写进日志。

## 受管配置出错时

调用返回 `Err(error)` 时，用 [`error.action()`](../../crates/ito-profile/src/error/action.rs) 决定下一步。保留原错误，才能查到冲突的控制版本、被拒绝的联网能力等细节。正在运行的任务另看 `status.activity`，任务受阻和发现对端失败时都可以用各自的 `action()`。

| `ErrorAction` | 应用怎么做 |
|---|---|
| `RetryLater` | 这次调用被拒绝。稍后用相同输入再试。创建、备份或还原时先检查目标 |
| `Wait` | 等待已经开始的工作，观察状态 |
| `ResolveOutcome` | 先核对原来的结果。添加可以用相同编号和输入找回回执。切勿重发后端动作。换密钥结果未知时先重新打开配置 |
| `Refresh` | 重新读取获准查看的状态。超时不能证明失败 |
| `CheckAccess`、`CheckHistory` | 分别检查授权和目录权限，或核对配置和存储世代并重新授权 |
| `CheckTaskId`、`CheckClock` | 核对原应用任务编号和输入，或修正时钟。重试添加时保留原编号。导出冲突时核对目标和暂存文件 |
| `CorrectInput`、`CheckLimits` | 修正输入，或缩小请求以符合下表的上限 |
| `FreeCapacity` | 腾出名额，列表过大时缩小订阅范围。已移除的任务要等到放开文件才归还名额。导出目标的累计上限不能靠释放名额恢复 |
| `FreeSpace`、`FreeSpaceAndRecheck` | 释放空间。后者可能已写入一些数据，保留原写者，交给 Ito 排空和复检 |
| `VerifyFiles`、`Recheck` | 检查原磁盘、文件和访问权限，或等待复检，按需继续下载 |
| `UnlockKeys`、`CheckTrust` | 找回原密钥，或修复系统证书信任后重开配置 |
| `ConfigureNetwork` | 检查[受管配置的联网能力](../design/networking.md#可以打开的能力)和当前条件。`UnsupportedNetwork` 列出全部不支持的项，原设置和原条件保持不变 |
| `VerifyRestore`、`VerifyExit` | 完成还原后的独立盘点，或核实旧写者是否退出 |
| `ReopenHandle`、`ReopenProfile` | 前者按需重开订阅或读者，后者先等原配置关停再重开 |
| `NewProfile` | 保留旧目录，在新配置和新目录中重新添加 |
| `Stop`、`Inspect` | 尊重取消，或保留现场等待人工核查 |

## 先判断属于哪一类

| 类别 | 例子 | 做法 |
|---|---|---|
| 暂时的 | `Busy` | 等一会儿再试，每次多等一些 |
| 情况变了 | `StalePlan`、`CursorExpired` | 重新读取，再决定。配置订阅自动处理游标过期 |
| 不知道结果 | `OutcomeUnknown` | 用原应用任务编号重试添加，其他操作先核对状态。不能当作失败 |
| 超出能力 | `OutOfRange`、`QuotaExceeded` | 缩小请求或释放占用。导出累计达到上限后不能登记新目标 |
| 不允许 | `Unauthorized` | 检查授权、目录或当前状态 |
| 数据有问题 | `Corrupt`、`InvalidPlan` | 停下来，保留现场 |

## 常见错误

| 错误 | 含义 | 做法 |
|---|---|---|
| `WrongEpoch` | 数据库换过版本，例如从备份恢复过 | 重新授权并核对备份中的任务。保留应用任务编号 |
| `RequestExpired` | 请求窗口已过期，而且没有回执 | 受管配置仍用原应用任务编号，独立宿主先查回执 |
| `RequestConflict` | 编号对应的输入改变，或导出的目标名或暂存名已被占用 | 核对原始输入。导出时保留已有文件并检查目标目录 |
| `UnsupportedSharing` | 受管配置不接受 `Seed` 和 `Always` | 按 `CorrectInput` 改用[下载期间上传或关闭](../design/seeding.md#设置受管任务) |
| `ClockRegression` | 系统时间倒退到窗口开始之前 | 等时间恢复，用原来的请求重试 |
| `UnmatchedEvidence`、`UnmatchedBinding`、`UnmatchedReply` | 后端的答复对不上任何记录 | 查询原来的操作，不要重发 |
| `RecoveryRequired` | 从备份恢复后还没核对 | 先完成 `verify_restore` |
| `PieceRecheckRequired` | 读回后发现某一片不对 | 已暂停的任务需要先继续。等待[复检和补片](../design/playback.md#为什么不会读到坏数据)后重新打开读者 |
| `Full` | 磁盘满，事务已撤销 | 清理空间后重试 |
| `OutputFull` | 文件写入或刷盘时空间或配额耗尽，部分数据可能已经写入 | [释放空间](../design/running-and-shutdown.md#输出磁盘写满)，保留原写者，不重发写入 |
| `Closed` | 正在关闭 | 不再提交 |
| `Unavailable` | 外部资源不可用，导出可能已登记改名许可 | 检查磁盘。导出按原路径核对，不重发改名 |

执行阶段另外会遇到：

| 错误 | 含义 | 做法 |
|---|---|---|
| `DriverNotBuilt` | 原来的下载后端不在 | 装回原后端，或证明它已退出。不会自动更换 |
| `CheckpointMissing` | 没有当前选集的进度记录 | 让原写者再保存一次，否则停止自动恢复 |
| `CheckpointRecheckRequired` | 还没有核对完 | 继续调用 `recheck` |
| `MetainfoUnconfirmed` | 旧任务补上元信息后，选集有数据但没有分片通过复检 | 保持暂停，提示用户[核实内容](../design/crash-recovery.md#补上元信息) |
| `IncompatibleCheckpoint` | 后端声明的格式前后不一致 | 保留占用，检查后端版本 |
| `PayloadPinUnavailable` | 暂时打不开要写的文件 | 隔一会儿重试，不影响暂停和移除 |
| `StopReportTooLarge`、`SelectionReportTooLarge` | 后端一次答复太大 | 缩小每页数量，查询原操作，不要重发 |
| `RetryInspection` | 查询本身没能完成 | 用 `retry_inspection` 继续 |
| `Planning` | 规则不允许这样做 | 看里面的原因，例如任务已移除、版本不一致 |

下载后端的 `Pending` 表示还没有准备好或没有空位，`Native` 表示 libtorrent 出错，要换新会话。跟踪器的错误见[来源与凭据](../design/sources-and-credentials.md#宿主看到这些结果时)。

## 上限

### 任务与请求

| 项目 | 上限 |
|---|---|
| 同时处理的消息 | 1,024 条、常规消息合计 11 MiB，其中 64 条、512 KiB 留给紧急工作。默认另容纳最多 9 条超大请求，共用一次完整文件组交换的空间，仍占消息名额 |
| 每个下载后端同时进行的调用 | 32 个 |
| 每个用户预留的任务编号 | 默认 64 个，宿主可以修改 |
| [导出副本](../design/export-and-delete.md) | 每个配置同时处理一个导出，每项任务最多登记 4,096 个目标。受理前遇忙会按配置等待。累计登记满额时新目标返回 `QuotaExceeded`，移除任务也不会清空历史 |
| 另存到其他目录 | 绝对路径的内部编码最多 4,096 字节，还要满足系统限制。目标盘缺少原子改名能力时可能返回 `Unavailable`。结果不明时按原路径核对 |
| 每位用户的任务上限 | 默认不限。`profile.set_task_limit(principal, Some(n))` 按尚未放开文件的任务计数，含暂停和移除中。零禁止新增，调低不会移除已有任务，`None` 解除限制 |
| 快照 | 同时 4 个名额，每个 1 MiB，30 秒内读完。受管配置的[完整列表](../design/subscriptions.md#任务很多时)按行宽占 1 到 4 个名额 |
| 分段快照 | 每段 4,096 个任务 |
| 订阅 | 16 个，每个预留 1 MiB，配置订阅只暂存一批，底层运行时最多积压 4 批 |
| 状态更新 | 每条订阅每 250 毫秒最多 64 条，每个任务只保留最新值 |

### 文件与种子

| 项目 | 上限 |
|---|---|
| 种子文件 | 100 MiB、1,000 万个编码记号。保留原始 `info`，重复键拒绝 |
| 元信息读写 | 每个配置另有 100 MiB 的并发限额，暂时不足时返回 `Busy` |
| 磁力链接 | 64 KiB、256 个参数 |
| 文件、选集和边界文件 | 在上述种子范围内不另设数量上限。符号链接和填充不列入可选文件 |
| [同时打开的文件](../design/file-ownership.md) | 每个文件组在桌面最多 128 个、手机最多 32 个。系统余量少时自动缩小，包含边界文件 |
| 分片 | 最多 2,097,152 片。v1 每片最多 536,854,528 字节，v2 和混合种子每片最多 256 MiB |
| 路径 | 1,024 字节、32 级，每级 255 字节 |
| [保存目录](../design/task-management.md#保存目录) | 每个配置最多 8 个，含默认目录。上级目录最多 128 级 |
| 来源 | 种子保留前 128 个可用来源，跳过类型错误的层、不可用及超过 4,096 字节的地址。手动提交的来源每批最多 128 个 |

### 播放

| 项目 | 上限 |
|---|---|
| 一次读取 | 8 MiB、1,024 片 |
| 每个任务同时读取的分片 | 8 个 |
| 整个配置的播放缓冲 | 64 MiB，大校验表另有 100 MiB 共用额度，布局索引单独按实际条目计费 |

### 联网与传输

| 项目 | 上限 |
|---|---|
| 同时打开的下载会话 | 每个进程 [8 个](../../limits/bt_session_slots.inc)，可用 `Session::MAX_DOWNLOADS` 读取上限 |
| [桌面连接数](../design/networking.md) | 单个任务默认 100 个，最多 200 个。合计默认 500 个，句柄不足时自动调低。手机默认值待真机测量 |
| 每个会话的限速 | 下载和上传默认不限速。设置限速时，每个方向最多 1,431,655,764 字节/秒 |
| [单任务上限](../design/task-management.md#改一项设置) | 连接数、下载和上传各取任务设置与会话份额的较小值 |
| [对端列表](../design/task-management.md#查看来源和对端) | 最多 200 个已握手的对端。客户端名超过 64 字节时留空 |
| DHT 引导节点 | 每次登记最多 16 个，受管配置可用 `ProfileOptions::dht_bootstrap` 替换整份列表 |
| 每次发现返回的地址 | 128 个 |
| 跟踪器请求 | 同时 4 个，每个最长 45 秒，答复 64 KiB |
| 跟踪器排期 | 最多 2,048 项。常规间隔、站点指定的下限和提前公告的条件见[最短公告间隔](../design/sources-and-credentials.md#最短公告间隔) |
| 下载接收暂停条件 | [64 项待完成的写入和校验](../design/networking.md)，不随连接数增加 |
| 一次磁盘请求 | 1 MiB |
| 上传缓存 | 每个会话 16 MiB、16 片 |
| [上传停止条件](../design/seeding.md#什么时候停下) | 最多 4 个，同类不重复 |

有些数字是宿主可以调低的默认值，见[运行与关闭](../design/running-and-shutdown.md)。
