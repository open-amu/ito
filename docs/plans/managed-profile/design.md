# 受管配置：分层、接口和命名

本页说明为什么这样分层、要先补哪些底层、给应用什么接口，以及为什么不用别的做法。步骤和完成标准见[计划](../managed-profile.md)。

## 三条主意

1. **数据库就是信箱。** 应用的操作直接提交到数据库，工作线程看到变化后去推动，中间没有另一条命令队列。平时的送达和重启后的恢复因此走同一条路。
2. **按谁拥有状态分线程，不按有几种循环分。** 同一个写者的控制、上传、检查点和联网本来就互斥，分给不同线程只会互相碰到 `Busy`。
3. **判断和执行分开。** `plan_drive` 只算出下一步，线程负责照做和等待，见[推动与关闭](driving.md)。

新的一层是单独的包，因为它要同时认识数据库、文件、凭据和下载后端，而 `ito-runtime` 只能依赖接口。`itod` 和 `ito-ffi` 改为依赖它。

## 先补的底层

下面的问题现在就有，手写循环的宿主也会遇到。放在新的一层里绕不过去。

| 现在 | 后果 | 改法 |
|---|---|---|
| 可以[排队时选择](../../design/file-selection.md#排队时选择)，但没有检查点[不能重启](../../../crates/ito-runtime/src/checkpoint/restart.rs) | 已派发的任务在选集确认之前退出，仍可能没有检查点 | 会话线程在选集确认后立刻保存第一个检查点，缺失时有证明才能退役 |
| 任何活跃写者没有核实，[其他写者就不能放宽联网](../../../adapters/ito-sqlite/migrations/027_network_sessions.sql) | 一个无法重启的任务，让全部任务不能联网 | 让写者单独退役，不再计入 |
| 正常关闭要求[每个活跃写者都有凭证](../../../adapters/ito-sqlite/src/shutdown/proofs.rs) | 旧写者没有后端，交不出凭证，配置从此不能正常关闭 | 同上 |
| 已移除的任务[不能重启](../../../crates/ito-domain/src/task/checkpoint/restart.rs)，旧后端又收不到停止 | 重开后马上移除，没有退出证明就放不开文件 | 同上 |
| 只有移除任务或关闭整个配置，会话才会结束 | 已完成的任务一直占着会话容量 | 同上 |

退役只接受两种依据：后端确认已关闭，并且能独占全部文件，与现在的关停凭证相同；或者独立的[退出证明](identity-and-exit.md#进程寿命锁)。正常关闭时就应当让写者退役，这样下次打开不需要退出证明。

没有证明时什么都不改，受阻原因要写明它还影响其他任务。

## 接口示意

这是现在的接口。接下来的改动见[宿主接口](../host-interface/calls.md)。

```rust
let profile = ManagedProfile::open(options)?;       // 弄清上次停在哪里，不开始传输
profile.configure_network(settings, conditions)?;       // 本次运行确认之后才传输
let client = profile.client(principal)?;                // 可以复制，可以交给别的线程
let mut view = client.snapshot(Filter::All)?;
let subscription = client.subscribe(view.cursor(), NonZeroU16::MAX)?;
let receipt = client.create(request, &metainfo, &sources)?;  // 返回时已经存盘
client.select(next_request, receipt.task, receipt.control_version, &files)?;     // 派发之前也可以
// 等选集确认、复检通过后再打开读者
let reader = client.open_reader(receipt.task, file, timeout)?;
let status = reader.read_at(offset, &mut buffer, timeout)?;
if let Some(batch) = subscription.next_batch(timeout)? {
    let statuses = batch.statuses;
    if let Some(durable) = batch.durable {
        view.apply(&durable)?;
        save(&view)?;                                  // 视图和游标一起保存
        subscription.acknowledge(view.cursor())?;
    }
    display(&view, statuses);                          // 只显示任务和控制版本匹配的状态
}
reader.cancel();
subscription.cancel();
let state = profile.shutdown(timeout)?;                    // 没有完成时可以再次调用
```

- 每次创建、选择或改变任务意图都带请求编号和请求窗口。应用先保存它们再提交，超时后用同一份重试，否则可能添加两次。
- 会阻塞的调用放在界面线程之外。读取和拉取都有时限，另一线程可随时取消。
- 第一次使用调用 `create`，启用备份调用 `restore`。`open` 找不到数据库时报错，不会新建。
- `options` 里由应用给出密钥库和域名解析缓存。编号和退出证明由 Ito 自己处理，见[编号与退出证明](identity-and-exit.md)。平台没有退出证明时也能打开，但能处理的情况更少。
- “本次运行确认”记在内存里。上次保存的策略可能允许联网，所以不能只看数据库。确认之前可以重新核对文件。
- 网络条件不改用户的意图。条件重新满足后，任务自己接着走。

## 命名

| 词 | 代码 | 依据 |
|---|---|---|
| 受管配置 | `ManagedProfile`，包 `ito-profile` | “配置”见公开术语表。“受管”与受管关停、受管传输一致，指由 Ito 代管。不用 `Engine`：`ito-engine` 指计划层 |
| 配置客户端 | `ProfileClient` | 一个调用方在一个配置上的入口。同一个包还要用 `ito_tracker::Client`，所以加限定。Kotlin 草案里的 `ItoClient` 对应它，实现时统一 |
| 播放读者 | `PlaybackReader` | 对应已有的读者 `ReaderId`。`ito_fs::Reader` 是文件的读句柄 |
| 推动步骤 | `plan_drive`、`DriveStep` | 计划层的函数一律 `plan_*`。结果是判断，不是提交，所以不叫 `DrivePlan` |
| 任务受阻原因 | `TaskBlocker` | 不用 `TaskHold`：`NetworkHold` 不包括缺少证明和后端不可用，这里包括 |
| 退役 | `retire` | 结束写者，保留占用 |
| 进程寿命锁 | `ProcessLock` | 与已有的 `ProfileLock` 区分：后者随数据库关闭放开，前者随进程结束放开 |
| 元信息 | `Metainfo`、`MetainfoBytes` | 沿用已有类型。不叫“元数据”，`MetadataStore` 已指来源增补 |

其余沿用现有的动词：`create`、`select`、`pause`、`resume`、`remove`、`configure_network`、`next_batch`、`cancel`、`shutdown`。

## 没有采用的做法

| 做法 | 为什么不用 |
|---|---|
| 只给一个 `drive()`，由应用反复调用 | 适合不做读写的协议库。Ito 一次刷盘可能要 0.8 秒，一次公告 45 秒，一个任务会拖住全部 |
| 每种循环一个线程 | 同一写者的几种工作互斥，会互相挡住 |
| 少量线程轮流处理全部任务 | 阻塞的调用会占满线程。换线程还要重新取回核对位置。要同时开上百个会话时再考虑 |
| 改成异步 | 底层都是阻塞调用。中途丢弃 `Future` 还会让人误以为操作没有发生 |
