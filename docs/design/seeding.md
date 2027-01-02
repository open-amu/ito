# 上传与做种

Ito 默认不上传。受管配置可以边下边传，选中的文件一旦下完就停止上传。要在下载完成后继续向其他人提供数据（做种），需要[自行装配](#自行装配)。

## 设置受管任务

添加时把策略传给 `AddOptions::sharing`。例如，允许在下载期间上传，累计发出 64 MiB 后停止。

```rust
use ito_profile::{AddOptions, SharingCondition, SharingGoal, SharingPolicy, TaskEdit};

let goal = SharingGoal::any(&[SharingCondition::UploadedBytes(64 << 20)])?;
let options = AddOptions::default().sharing(SharingPolicy::DuringDownload(goal));
let receipt = client.add(key, &torrent, options)?;
```

首次策略和选集一起存盘。用同一个应用任务编号重试添加时，要传入**首次**的选项，即使后来改过策略。重试只找回原回执，不会撤销后来的设置。

已有任务可以直接改。下面的调用关闭上传，要求任务仍是界面看到的版本，成功时返回控制版本。

```rust
let view = client.task_view(receipt.task)?;
let version = client.configure_task(
    receipt.task,
    TaskEdit::Sharing(SharingPolicy::Disabled),
    Some(view.record.control_version),
)?;
```

- 最后一个参数传 `None` 表示按最新状态执行。传入旧版本时，即使目标相同也要先刷新。版本匹配且策略相同，直接返回原版本。
- 排队、暂停或离线时都能设置。改策略无需暂停，也不会改变运行意图或选集。实际变更会推进控制版本，已有的[播放读者](playback.md#哪些操作会中断播放)要重新打开。
- 有待处理的[主动复检](task-lifecycle.md#主动复检)时，变更策略要等这次请求结束。等候预算耗尽返回 `Busy`。重复当前设置无需等待复检。
- 受管配置只接受 `Disabled` 和 `DuringDownload(goal)`。传入 `Seed` 或 `Always` 会得到 `ProfileError::UnsupportedSharing`。

## 何时开始上传

保存策略只代表用户的要求。Ito 在后台等候写者确认选集、完成必要的复检并获准联网。每次打开上传都要先封存检查点，取得只对本次执行、写者、选集和控制版本有效的许可。旧许可不能在暂停、改选、重启或还原后重用。

用 `client.task_view(task)?.status.sharing` 或[订阅](subscriptions.md)里的同一字段查看。`policy()` 给出这次修订对应的策略，`state` 单独说明上传情况。边下边传时，下载仍可显示 `Activity::Transferring`。

| `UploadState` | 怎样显示 |
|---|---|
| `Disabled`、`Paused`、`Removed` | 未要求上传、已暂停或已移除 |
| `Pending` | 等待写者、采样或联网核对 |
| `Waiting(reason)`、`Blocked(cause)` | 与下载一起等待或受阻，按下载的原因处理 |
| `Active` | 写者已确认上传许可。实际速率和连接数看 `status.traffic` |
| `Complete(done)` | 选集已完成，即使只选了一部分文件也停止 |
| `ManualStop`、`Reached(condition)`、`AllReached` | 用户要求停止、某个条件已满足或所有条件都已满足 |
| `HoldForRatio` | 分享率无法确定，说明原因并请用户改用字节数或时长 |

停止上传不删除文件，也不暂停下载。订阅可能先收到策略变化，旧写者随后才关掉上传开关。显示停止原因时，正在发送的数据可能还没发完。

## 上传前先核对

缓存里没有请求的分片时，Ito 从磁盘读出整片，核对校验值。通过后，小分片可以直接从缓存交付。大分片只缓存块摘要，交付前必须重读涉及的块并核对摘要。校验不符，或在原文件身份可核验时仍反复读不出这一段，Ito 会立刻关闭上传，把这一片标成可疑。重新核对后才能再上传。

如果上传读取被拒绝、文件被移走，或外接盘暂时离线导致无法核对原文件，Ito 会先撤销上传许可。这次请求不发送数据，保留原选集和已核验的分片。文件恢复后仍须取得新许可。

跨越两个文件的分片，如果其中一个文件没有选中，这一片不上传。每个下载会话最多缓存 16 MiB、16 片，同时最多有 32 个 16 KiB 的块在等待发送。播放、写入和校验排在上传前面。

## 什么时候停下

`SharingGoal::CONTINUOUS` 不另设截止条件，仍受上传策略限制。`SharingGoal::MANUAL_STOP` 要求立即停止。用 `SharingGoal::any` 或 `all` 组合以下条件，分别表示任一满足或全部满足。至少传一个条件，同类只能出现一次，数值必须为正。

| `SharingCondition` | 满足条件的依据 |
|---|---|
| `WantedComplete` | 已选文件全部下完 |
| `UploadedBytes(n)` | 累计上传至少 n 字节 |
| `ActiveMillis(ms)` | 能证明允许上传且有内容可传的时间达到指定毫秒数。暂停、读取失败和休眠不计 |
| `Ratio { uploaded, downloaded }` | 实际上传量与实际下载量之比至少达到指定比例 |

Ito 按采样判断，两次检查之间可能多传一些。界面可以先显示本次采样已达标。受管任务以**首次证明达标并成功封存的检查点**为准，保存停止原因。达标后，即使继续下载使分享率下降，或改选了还没下完的文件，原策略也不会再次打开上传。重启后同样如此。只有改成不同的策略才会重新判断，累计值仍按整个任务计算。

## 统计缺口

`status.sharing.totals` 取当前采样或适用的已封存记录。没有可用记录时为 `None`，应显示未知。`downloaded_bytes()` 和 `uploaded_bytes()` 统计实际收发的内容，可能包括重复块。进度条用 `status.verified`。`active_ms()` 是有效上传时间。

强行结束程序时，最后一次封存后的变化可能丢失。从备份还原时只沿用备份里的受管策略和已封存证据，仍须重新核对文件和联网条件。用 `gaps()` 分别查看下载、上传和时长的缺口。有缺口的累计值是下限，仍能证明已达到绝对数量或时长。

`ratio()` 返回 `(上传字节数, 下载字节数)`。任一方向的字节数有缺口，或下载量为零时，返回 `None`。仅时长有缺口时仍能计算分享率。下载尚未完成且没有缺口时，可等第一笔下载再计算。若任一方向的字节数有缺口，或选集已完成却没有下载量，依赖分享率的目标会暂停上传。若 `any` 中另一条件已满足，仍可判为达标。

## 自行装配

自行装配的宿主对当前写者调用 [`Checkpoints::configure_sharing(binding, policy)`](../../crates/ito-runtime/src/checkpoint/sharing.rs)。还可以选 `Seed(goal)`，只在整个种子全部核验后做种，或选 `Always(goal)`，允许下载中和完成后上传。选中的文件都下完，但仍有其他片未核验时（`WantedOnly`），不能用 `Seed` 做种。

这类设置随写者检查点保存，不推进用户的控制版本。从备份还原后要重新设置。明确提交过的受管策略优先，后来通过受管命令关闭也算。底层设置不能覆盖它。

修改设置后立即调用 `drive_sharing`。进度或用户意图变化时也要调用，另需定期调用并继续封存检查点。返回 `Active` 表示已打开，`Pending` 表示仍在切换或发送，`Stopped` 才表示已经关闭且没有残留发送。答复丢失时先核对原动作。文件暂时不可用时用 `check_transfer_files` 核对，恢复后再调用 `drive_sharing`。

相关实现见[受管入口](../../crates/ito-profile/src/client/edit/submit.rs)、[停止条件](../../crates/ito-domain/src/sharing/goal.rs)和[上传读取](../../native/ito-lt-sys/cpp/disk/upload.cpp)。速度测量见[性能数据](../reference/performance.md#做种)。
