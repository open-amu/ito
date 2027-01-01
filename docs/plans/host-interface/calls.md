# 宿主接口：调用与规定

本页规定改完之后的接口长什么样、每个调用保证什么。步骤和完成标准见[计划](../host-interface.md)。名字在写进术语表之前都可以改。

## 接口示意

```rust
let profile = ManagedProfile::open(ProfileOptions::new(database, downloads))?;
profile.configure_network(settings, conditions)?;       // 每次打开都要确认一次
let client = profile.client(principal)?;

let torrent = Torrent::parse(&bytes)?;                  // 标题、文件名和来源一次取出
let film = torrent.files().iter().find(|file| is_video(file)).ok_or("no video")?;
let options = AddOptions::new(FileChoice::Only(vec![film.file_id]));
let task = client.add(host_task_id, &torrent, options)?.task;  // 返回时已经存盘

let list = client.subscribe(Filter::All)?;
while let Some(update) = list.next(timeout)? { show(update); }

client.pause(task, None)?;
client.resume(task, None)?;
let reader = client.open_reader(task, film.file_id, timeout)?;
let status = reader.read_at(offset, &mut buffer, timeout)?;
reader.cancel();                                        // 可以从别的线程调用
profile.shutdown(timeout)?;                             // 没有完成时可以再次调用
```

用 `error.action()` 取得[配置错误的处理建议](../../reference/errors-and-limits.md#受管配置出错时)。对象可以跨线程使用，互不借用。需要等待的调用都有时限。订阅和读者的 `cancel()` 可从别的线程调用，立即返回，可以重复调用。它只中断这个对象的等待。

## 添加任务

- **编号由应用起**，用 `HostTaskId` 保存 UUID 的 16 个字节。应用先保存这个编号再提交。它在同一个配置、同一个用户之内唯一。
- 一次提交写入编号、元信息、来源、标题、首次选集和文件占用。中途结束时，要么全部存在，要么都不存在。
- 用同一编号重试时，和**最初的**输入比较。相同就返回原来的回执，即使任务后来已经暂停、改选或移除。不同就报冲突，什么都不改。显式列表按文件编号排序，和全选分开核对。外层编码先规范化，等价别名能重试。核对完整的内容标识、元信息摘要、有序来源、原保存目录的身份、初始运行要求和上传策略。
- 用 `profile.set_task_limit(principal, Some(n))` 限制尚未放开文件的任务数，含暂停和移除中。授权前可设，零禁止新增，`None` 取消上限。调低不移除任务，不影响原回执。还原后沿用备份的上限。
- 移除之后想重新添加同一个种子，要用新编号。
- 从备份还原后，编号仍指向备份里的那个任务。备份里没有的编号按新任务处理。
- `FileChoice::All` 超过 256 个文件时，在写入任何东西之前拒绝。这个上限[以后取消](../sessions-and-seeding/many-files.md)。
- 种子缺少必需的分片层时，`Torrent::parse` 直接报错，不用应用另外检查。
- 需要保存来源而密钥不可用时，整个 `add` 失败，不会丢掉来源再添加。
- `AddOptions` 装下全部选项：选哪些文件、添加后是运行还是暂停、[下载时的上传策略](../sessions-and-seeding/seeding.md#应用怎样使用)和[保存目录](../../design/task-management.md#保存目录)。增加选项时不改 `add`。默认添加后就运行。选项也算在“最初的输入”里。

内部仍然使用请求编号和请求窗口，但不再交给应用。“一个编号最多对应一个意图”这条规则不变，只是编号换成由应用起。

[第 17 版迁移](../../../adapters/ito-sqlite/migrations/043_host_tasks.sql)、[启动检查](../../../adapters/ito-sqlite/src/selection/validate.rs)和[重建](../../../adapters/ito-sqlite/src/selection/preselection.rs)都接受有原始添加回执的首个选集。控制版本和修订号从 1 开始，实际生效仍要核对写者的答复。

每位用户只留一个未提交的内部添加窗口。下次添加时可以收回它的预留，已提交的回执和自行装配宿主的请求不受影响。短暂拒绝后复用已经核实的候选文件，再次打开时核对身份。提交前强退可能留下未占用的空文件，不能按名字接管或删除。见[决定](../../../.agent/decisions/host-task-id.md)。

## 改变任务

- `pause`、`resume`、`remove`、`select` 和 [`configure_task`](../../design/task-management.md) 表达的是要达到的状态。按位置替换或删除跟踪器时必须带上原槽位和原版本，遇到版本冲突先重新读取，避免改到另一个地址。
- 可以传入看到的控制版本。传了就只在没人改过时执行，否则返回 `VersionConflict`。不传就按最新状态执行。远程管理必须传。
- 任务已经是要求的状态时，直接返回当前的控制版本，不产生新版本。即使目标相同，也要先通过授权和显式版本检查。
- **磁盘写满或文件反复读错之后，一次 `resume` 就能请求重试。** Ito 仍要等原写者[完成刷盘或退役](../../design/running-and-shutdown.md#输出磁盘写满)。只有原来的写者和控制版本能用这次重试。
- `ProfileOptions::wait_budget` 默认为 10 秒，零表示只试一次。调用自己的时限优先。预算耗尽返回 `Busy`，已排队或正在执行的数据库操作可能超出预算。
- 任务正在交接时，Ito 在时限内等待。只有确定没有被接受的操作才自动重试。结果未知时，先用原来的内部请求查清，再决定是否重试。

## 订阅

- 第一次 `next` 给出完整列表 `ListUpdate::Full`，之后给出变化的行 `Changed`。每行都是完整的 `TaskView`。同一任务可以出现多次，要按交付顺序覆盖。返回 `None` 时可以继续等。
- 需要重新取快照时，订阅自己完成，再给出一份完整列表。应用不会看到 `CursorExpired`。
- 再次调用 `next` 就表示上一份已经处理完。应用重新启动后从完整列表开始，不用保存位置。
- 任务多时分段取快照，用事件补齐到最后一段的位置。完整列表按行宽借用[快照名额](../../design/subscriptions.md#数量限制)，最多 4 MiB。超过时返回 `QuotaExceeded`，可用 `Filter::Range` 缩小范围。标题按 255 字节计入行宽，已重新核算，见[决定](../../../.agent/decisions/list-updates.md)。

远程管理需要在断线后接着读，继续使用运行时已有的游标。

## 播放

- 已下完的文件[直接读取](../sessions-and-seeding/direct-playback.md)，不等会话。没下完的，`open_reader` 在时限内等到会话、选集确认和复检完成。
- 只有成功交付数据才延长读租约。拖动、超时和取消都不会续期。空闲 30 秒后让出文件，下次读取时重新取得，仍受那次读取的时限约束。
- 任务已移除，或文件已不在选集里，返回 `ReaderClosed`。
- 空闲的读者不能妨碍移除、关闭和会话让位。

## 标题和文件名

- 标题取自种子名，最多 255 字节。名字来自种子，不可信。显示和保存用同一套[清理规则](saved-files.md#名字怎样定)，磁盘上只出现清理过的名字。
- 文件的顺序必须和原生布局一致，包括填充文件、v2 和混合种子。要用测试证明，不能只按清单里的顺序猜。
- 已保存外层 `encoding` 的规范名称。原生库不接触这个字段。清理只适用于结构有效的种子，见[实际规则](../../design/file-selection.md#标题和文件名)。
- [单个文件的进度](../../design/file-selection.md#单个文件的进度)按文件内的字节统计。没有适用记录时保留选中状态，进度未知。

## 默认能力

| 能力 | 默认 | 规定 |
|---|---|---|
| 域名解析 | 系统解析 | 每组选项最多同时两次系统调用，不排队，关停丢弃结果。公告只读解析好的结果，不等待解析。不使用搜索后缀。解析失败一律当作暂时不可用，不能当作“没有地址”，否则私有种子会错误地切换跟踪器。以后支持代理时必须关闭，否则会泄露域名 |
| 密钥库 | 系统密钥库 | macOS 的钥匙串由应用明确指定。`rotate_key` 由 Ito 选版本，确认插入后才启用。还原不初建比对密钥，见[默认能力和限制](../../design/sources-and-credentials.md#受管配置的默认能力) |
| 安卓上下文 | 无，由应用传入 | 没有它就不能使用 HTTPS 跟踪器和系统密钥库 |

应用可以传入自己的非阻塞解析缓存和密钥库。Android 上用 `ProfileOptions::android_context` 提供上下文。

## 没有采用的做法

| 做法 | 为什么不用 |
|---|---|
| 在 Kotlin 里保存请求和重试 | 只是把责任换了地方，每种语言都要写一遍 |
| 由 Ito 生成添加编号 | 应用崩溃后不知道编号，无法判断是不是同一次添加 |
| 用内容标识当编号 | 分不清重试和移除后重新添加 |
| 改成异步接口 | 底层都是阻塞调用。UniFFI 也不能直接取消异步调用，或在异步调用里借用缓冲区 |
| 让外部语言回调提供解析和密钥 | 又把责任推给应用 |
| 在 `ito-ffi` 里写转发类型 | Rust 不允许给别的包的类型加方法，只能逐个包一层 |
