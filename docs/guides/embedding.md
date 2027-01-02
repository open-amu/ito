# 接入宿主

使用 Ito 的应用叫作宿主。接入时优先用 `ito-profile` 的受管配置，应用传入用户操作和联网条件，Ito 在后台推动任务，直到应用关闭配置。

## 运行示例

按[构建与检查](build-and-check.md#编译-libtorrent-部分)准备好原生依赖，在仓库根目录运行[受管配置示例](../../crates/ito-profile/examples/managed_profile.rs)。

```sh
cargo run --locked -p ito-profile --no-default-features --features native --example managed_profile
```

示例在临时目录里新建配置，全程离线。一次提交种子、选集和上传策略，用订阅核对结果，再关闭上传、设置单任务上限和文件先后、打开读者，确认读取超时后缓冲区保持原样。正常关闭后会清理目录。`./tools/check.sh native` 也会运行这个示例。

## 打开受管配置

应用分别持有受管配置 `ManagedProfile`、配置客户端 `ProfileClient`、配置订阅 `Subscription` 和播放读者 `PlaybackReader`。这四个对象互不借用，都满足 `Send + Sync + 'static`，实例方法用 `&self`。可把对象交给工作线程，或用 `Arc` 在多个线程间共享。会阻塞的调用要放在界面线程之外。

1. 准备数据库和保存目录的绝对路径。数据库要放在保存目录之外。一次可以登记[多个保存目录](../design/task-management.md#保存目录)，添加时用 `AddOptions::output` 选择。只有新建配置时可以让 Ito 创建最后一级目录。打开和还原的要求见[登记目录](../design/file-ownership.md#登记目录)。
2. 调用 `ProfileOptions::new(database, downloads)`。默认使用[系统解析和密钥库](../design/sources-and-credentials.md#受管配置的默认能力)。macOS 要明确指定钥匙串。用 `keys` 或 `resolver` 可以换成应用自己的实现。换密钥用 `profile.rotate_key()?`，保留所有仍在用的旧版本。启用分布式哈希表（DHT）后，Ito 自动选择本机地址，使用两个默认引导节点。只有要替换节点时才调用 [`options.dht_bootstrap(&nodes)?`](../../crates/ito-profile/src/options.rs)，提供 1 至 16 个不同的公网 IPv4 地址、带方括号的公网 IPv6 地址或域名，每项附上 1024 至 65535 之间的端口。
3. 新配置调用 `ManagedProfile::create(options)`，日常启动调用 `ManagedProfile::open(options)`。找不到数据库时 `open` 会报错。配置编号和存储世代由数据库保管，也可用 `options.expected(profile_id)` 核对指定的配置编号。
4. 用 `ito_profile::info()` 查看版本、后端和联网能力，用 `profile.network_policy()?` 读回保存的设置。每次启动或网络变化后，调用 `profile.configure_network(settings, conditions)?` 确认[联网条件](../design/networking.md)。确认前只做本地工作，离线可传 `NetworkSettings::CLOSED`。并发确认以最后成功提交的策略为准。`NetworkLimits::default()` 在桌面请求合计 500 个连接，下载和上传都不限速。单任务默认 100 个连接。公开的 v1、v2 和混合种子可在 `NetworkCapability::OutboundTcp` 基础上按需启用跟踪器、`Dht` 和 `Pex`。同时打开 `Ipv6` 可连接 IPv6 对端。再加上 `Listen` 可以接收入站连接，启用 `Utp` 或 `PortMapping` 都需要同时允许监听。网卡、网关和[端口](../design/networking.md#监听和端口映射)由 Ito 选择。DHT 会在核对监听地址后[登记端口](../design/networking.md#发现别人)，对端交换（PEX）通过已有连接接收候选地址。两项默认关闭，私有种子始终不用，见[发现别人](../design/networking.md#发现别人)。
5. 可以先用 `profile.set_task_limit(principal, Some(10))?` 设置[每位用户的任务上限](../reference/errors-and-limits.md#任务与请求)。这不会授权。应用核实用户身份后调用 `profile.client(principal)`。多个线程要共用同一份授权时复制客户端。对同一用户再次调用 `client` 会使旧授权失效，`profile.revoke(principal)` 可撤销授权。

### 预留文件描述符

打开配置时 Ito 会根据进程句柄余量自动降低总额。确认后读取 `profile.network_policy()?.policy().settings().limits()`，用 `connections()` 查看可用总额，`handle_limit()` 有值表示受进程句柄限制。句柄上限在打开时读取，Ito 会按各目录里仍打开的选中文件重新分配额度。同一进程中的多个配置各自取样。其他配置或宿主稍后仍可能用尽余量。
写者会为每个选中的文件保持一个打开的句柄。在 macOS 和 Linux 上，每个句柄占用一个文件描述符。暂停后改选时，新旧两组文件会同时打开一段时间。多个任务同时启动时，单是各会话的工作线程就可能用完剩余的描述符。估算峰值时要合计所有会话。以 macOS 为例，每个受管配置还要为数据库和锁预留 9 个描述符。三个连接分别打开主文件和 WAL 日志，共用一个共享内存文件，另有两把锁。备份目标、网络连接、临时核对文件和宿主自己的操作还需另留余量。

Ito 不会更改进程的软上限。描述符用尽时，新的选集可能暂时打不开，已经发出的暂停或移除也可能要等到有空闲描述符才能完成。若任务在启动或下载中因此中断，腾出描述符后，Ito 会[核对原文件，按当前意图决定是否重新派发](../design/running-and-shutdown.md#输出根目录暂时不可用)。

## 提交操作

应用先为这次添加保存一个 UUID（`HostTaskId`），保留原种子和选项。它在同一配置、同一用户下唯一。字符串可用 `parse()` 读取，也可以用 `HostTaskId::from_bytes` 传入 16 字节。

1. 用 `Torrent::parse(&bytes)?` 解析完整种子。用 `torrent.title()` 和 `torrent.files()` 显示[标题和可选文件](../design/file-selection.md#标题和文件名)。缺少必需的分片层时解析失败。
2. `AddOptions::default()` 表示全选并开始下载。选择部分文件用 `AddOptions::new(FileChoice::Only(files))`，其中 `files` 是完整的文件编号列表。可一次选中全部文件。`client.files(task)` 对尚未建立的文件返回 `saved_path = None`、`missing = false`。用 `.paused()` 保持暂停，用 [`.sharing(policy)`](../design/seeding.md#设置受管任务) 允许边下边传，默认不上传。
3. 调用 `client.add(key, &torrent, options)?`。返回的 `AddReceipt.task` 是后续调用的任务编号。选集、运行意图和上传策略已经一起存盘。用 `client.task_view(task)?` 查看进展，再用 `client.files(task)?` 查看文件。**添加结果不确定时，原样再调一次**。即使任务已经改选或移除，返回的仍是首次回执。移除后重下要用新的应用任务编号。
4. 调用 `client.pause(task, None)?`、`client.resume(task, None)?`、`client.remove(task, None)?`、`client.select(task, None, &files)?` 或 [`client.configure_task(task, edit, None)?`](../design/task-management.md#改一项设置)。参数 `None` 表示按最新状态执行，替换或删除跟踪器时必须指定版本。传入 `Some(view.record.control_version)` 可防止覆盖后来的操作。状态已符合要求时返回当前控制版本。暂停还会取消待处理的主动复检，即便任务已暂停，这次取消也会推进控制版本。移除后要等写者停止、读者关闭才放开文件。普通移除保留原件。要[导出副本或确认删除](../design/export-and-delete.md)，请在移除前办理。

怀疑文件损坏或确定要补回缺失文件时，调用 [`client.recheck(task)?`](../design/task-lifecycle.md#主动复检)，看 `record.recheck_requested` 和 `Activity::Checking`。要中断可再点暂停。正常下载时要先确认暂停再[改选](../design/file-selection.md#改选)。新执行尚未派发时，可在暂停中[多次改选](../design/file-selection.md#排队时选择)，写者只会收到最后一组文件。

调用失败后用 `error.action()` 查看[下一步](../reference/errors-and-limits.md#受管配置出错时)。任务交接或名额暂时用完时，Ito 会等候。用 `options.wait_budget(duration)` 设置等待预算，默认 10 秒，零表示只试一次。调用自己的时限优先。已经排队或在执行的数据库和文件操作可能超出时限。`Busy` 表示这次没有受理，稍后再试。遇到 `VersionConflict` 时重新读取任务，再决定是否改变它。

## 观察和播放

单个任务用 `client.task_view(task)?` 查看，`TaskView.title.as_deref()` 读取标题。持续观察时，用 `let list = client.subscribe(Filter::All)?;` 开始[订阅](../design/subscriptions.md#正常的用法)。第一次 `list.next(timeout)?` 给出完整列表。收到 `ListUpdate::Full(rows)` 就替换整个列表，收到 `ListUpdate::Changed(rows)` 就按顺序用 `row.record.task` 覆盖对应的行。处理完再拉取，返回 `None` 时可以继续等。

- `record` 和快照中的任务记录相同。`record.progress` 为 `Some(value)` 时，用 `value.verified_bytes()`、`value.wanted_bytes()` 和 `value.completion()` 读取上次封存的[选集进度](../design/file-selection.md#怎样算下完)。只看完成度可用 `record.completion()`。没有适用记录时，进度和完成度都为 `None`。
- 显示进度条时，读取 `status.verified` 中的 `bytes` 和 `wanted`。Ito 优先采用当前写者对当前选集的采样，暂停时保留到封存成功。缺少采样时用已记录的进度，等待会话或重开配置后也能显示。只有进度未知时才为 `None`。复检期间仍显示上次封存的进度，`Activity::Checking` 单独统计已经检查的字节，包括缺失的分片。
- `status.activity` 表示当前活动。联网条件允许时，新建或继续任务会先显示 `Starting`。等写者确认选集或解除暂停，再等联网生效即可，无需改动网络设置。`Waiting` 会自动重试，`Blocked(reason)` 可以通过 `reason.action()` 取得建议操作。遇到 `ExitProof` 用 [`client.exit_review(task)?`](../design/crash-recovery.md#旧写者和宿主一起消失时) 取得待确认的说明。用户确认后调用 `client.verify_exit(&review)?`，仍须独立核实进程已退出。
- 暂停后，先确认 `record.control_version` 与调用返回的版本一致，且意图是 `Paused`。`Idle` 表示暂停已生效，排队中的任务可能跳过 `Stopping`。需要单独核实当前活动时，可调用 `task_view`。
- `status.traffic` 只给出当前会话的收发速率和连接数。首次采样的速率为零。交付时若文件缺失、磁盘已满或样本已满 3 秒，速率归零，连接数为 `None`。累计收发字节、分享率和时长看 [`status.sharing.totals`](../design/seeding.md#统计缺口)，上传策略和状态看 `status.sharing.policy()` 和 `status.sharing.state`。
- `status.listening` 显示最近一次监听结果。`Active { port, utp, mapping }` 给出已核对的本机端口、uTP 和映射状态，不能保证公网可达。映射默认关闭（`Mapping::Off`），还可能是没有合适的网关（`Unavailable`）、申请失败（`Failed`）或已确认租约（`Active`）。`Pending` 表示尚在核对，`Unavailable` 表示没有可用的监听地址，`PortUnavailable` 表示监听失败，正在等待重试。`Off` 表示当前没有有效的监听报告，也可能还在撤回上一份授权。需要确认所有资源都已收回时检查关停结果。
- `status.network` 有值时，用 `denial(feature)` 查看某项能力为何受限。`status.discovery` 汇总当前来源。没有路由或正在复检时为 `Off`。跟踪器失败时，只要 DHT 已就绪或已有连接协商好 PEX，仍显示 `Active`，此时也可能还没找到对端。`Waiting` 给出[最短公告间隔](../design/sources-and-credentials.md#最短公告间隔)的剩余时间，零表示还在等引导、认证或连接，没有预计时间。`Failed(issue)` 表示当前没有来源成功，已有连接仍可传输。用 `issue.action()` 查看建议。
- `DiskFull` 的处理见[输出磁盘写满](../design/running-and-shutdown.md#输出磁盘写满)。缺少元信息的旧任务可移除后重新添加，见[旧任务](../design/crash-recovery.md)。
- 重启后，已完成且不需要继续分享的任务保留文件占用，不启动会话，也不探测文件。外接盘上的文件若已移走，要到打开读者、重新核对时才能发现。打开已完成的文件时，Ito 会锁住文件组并逐片核对，即使暂停或八个会话都在下载也可以播放。
- 用 `client.files(task)?` 读取[实际保存位置](../design/file-ownership.md#文件被改名或移走)。`missing` 为真时提示用户放回原件。下载中也会显示正常文件名，正式交给外部播放器之前先核对进度。**播放**时用 `client.open_reader(task, file, timeout)` 打开读者，`read_at(offset, &mut buffer, timeout)` 从文件内指定位置读取。`ReadStatus::Ready` 表示已填满，超时或失败时缓冲区不变。成功读取会续期，空闲 30 秒后让出文件，下次读取会重新申请，详见[播放](../design/playback.md)。
- 同一订阅正在拉取时，另一次拉取立即返回 `Busy`。同一读者也只能有一次读取。另一线程可调用 `subscription.cancel()` 或 `reader.cancel()`，立即返回且可重复。取消只影响这个对象，能唤醒正在等新事件或播放线程答复的调用。已经排队或执行的短查询会继续，数据库所在的磁盘没有响应时，被取消的调用也要等查询结束。调用返回 `ProfileError::Cancelled`，不交付列表更新、不改缓冲区。已经开始的复制照常完成。播放线程随后释放读租约。

## 备份和关闭

`profile.backup(destination)` 使用打开配置时预留的[备份连接](../design/storage.md#备份和还原)。多个备份依次进行，查询、订阅和播放可继续。从备份还原调用 `ManagedProfile::restore(options, backup)`。还原时联网重置为全部关闭，任务数量上限、排队顺序和任务设置取备份时的值。要沿用后来的上限，在重新授权前设置。旧授权和内部请求失效，须重新授权并订阅。备份里的应用任务编号仍然有效，备份之后添加的编号可重新使用。本次还原中用 [`profile.restore_review()?`](../design/crash-recovery.md#从备份还原) 取得清点结果，用户核实后交给 `profile.verify_restore(&review)?`。证据不全时保持冻结。

退出前调用 [`profile.shutdown(timeout)`](../design/running-and-shutdown.md#正常关闭)。多线程可同时等待，各用自己的时限。关停也要等备份完成。多个会话一起退役时，Ito 在排空名额归还后唤醒等待的写者，应用无需逐个暂停任务。到期仍未关停时，Ito 返回 `TimedOut` 并保留配置锁。请保留原对象，稍后再次调用。只有 `ShutdownState::Clean` 表示已正常关闭。无需先丢弃客户端、订阅或读者。关停后，旧对象提交操作、拉取或读取都会得到 `ProfileError::Closed`。直接丢弃未关停的配置，下次打开时需要[核对上次的状态](../design/crash-recovery.md)。

依靠进程寿命锁自动恢复前，先核对[平台和验收范围](../platforms/README.md#进程退出证明)及[本地卷的挂载条件](../design/crash-recovery.md#旧写者和宿主一起消失时)。Windows 宿主不要把数据库、锁或载荷文件的句柄复制给其他进程。使用 Linux 容器时，检查[更换容器的条件](troubleshooting.md#停不下来放不开文件)。缺少退出证明时，Ito 保留文件占用，旧写者可能阻止放宽联网限制和正常关闭。

## 自行装配

需要直接使用底层接口的宿主可参考测试工程的 [Host](../../tests/src/database.rs)。以下步骤只适用于自行装配的宿主，它要自己安排定时调用和线程，也要提供时钟、解析缓存和密钥库。

### 装配

1. **打开数据库。** 第一次用 `SqliteStore::create`，平时用 `SqliteStore::open`，从备份还原用 `SqliteStore::restore`。用 `store.history()` 取得配置编号和存储世代，见[数据存储](../design/storage.md#一个配置一个数据库)。
2. **创建一个 `Scheduler`。** 整个配置只能有一个，所有入口共用。
3. **打开保存目录。** `Root::register`。目录必须是空的或以前登记过的，而且只有当前用户能写，见[文件归属](../design/file-ownership.md)。
4. **分配会话。** 用 `Service::per_task` 和 `Files::per_task` 时，新任务的后端实例编号等于任务编号。已有任务保留原实例。需要固定会话的宿主仍可用 `new`。
5. **准备密钥。** 全新的配置调用一次 `Vault::provision`。以后启动只读取，不再生成，见[来源与凭据](../design/sources-and-credentials.md)。
6. **处理上次留下的事情。** 见下文“启动时”。

登记后端前重新读任务，把存储历史、任务和本进程为该任务登记过的最大会话世代交给 `registration_session`。待派发（`Ready`）的任务用记录里的会话。其他任务取记录里的世代、本进程的最大值和存储世代乘以 2³² 三者中的最大值再加一。重启或退役的事务会记下新值。

同一实例的同一世代不能同时登记两次。明确返回 `Busy` 时保留本次登记，稍后再试。结果未知时先重新读任务。

一个配置同时只能被一个进程打开，第二个会得到 `Busy`。

### 给用户授权

宿主先确认用户是谁，再调用 `SqliteStore::authorize` 得到一份授权，之后每次提交和查询都带上它。

- 重新授权会让旧授权立刻作废。`revoke` 撤销授权，连以前的回执也看不到。
- 提交操作还需要一个**请求窗口**，用 `issue_window` 签发，并规定多少秒内有效。窗口在程序重启后仍然有效。
- `set_claim_limit` 限制一个用户同时占用多少个任务的文件，默认不限制。移除后还没停好的也算在内。`set_reservation_limit` 限制预留的任务编号，默认 64 个。

正式使用时传入 `ito_runtime::SystemClock` 作为时钟。

### 添加一个下载

1. 用 `Metainfo::extract` 分出[元信息和来源](../design/sources-and-credentials.md#元信息和内容标识)。如果 `has_required_piece_layers()` 返回假，请用户提供完整的种子文件。
2. 把 `metainfo_bytes()` 交给 `Files::create_with_metainfo`。有来源时用 `Files::sources(...).create_with_metainfo` 一并提交来源列表。保存请求编号和窗口，超时后用原请求重试。
3. 用同一份元信息注册下载后端。公开种子用 `Libtorrent::with_trackers`，私有种子用 `with_private_trackers`。需要时加上 `with_discovery`、`with_listener` 或 `with_proxy`。
4. 调用 `Delivery::dispatch_files` 开始执行。
5. 调用 `pump` 直到拿到文件清单，用 `Files::select` 提交选择，再用 `Controls::drive_selection` 推动到生效。
6. 用 `Network::configure` 保存联网策略，`prepare` 和 `drive` 下发并核对。
7. 用数据库里最新的任务调用 `start_transfer`，再用 `Network::announce` 向跟踪器要地址。

只有不带元信息的输入才使用 `Files::create` 或 `Sources::create`。自行封装后端时，`ManagedDriver::content_id` 必须转发实际登记的内容标识。第 7 步必须在选集和联网都确认之后。提前调用会返回 `Unauthorized`。私有种子有多个跟踪器时，见[切换步骤](../design/sources-and-credentials.md#私有种子的备用跟踪器)。

### 主循环

自行装配的宿主要在工作线程定期调用下表中的接口。

| 调用 | 做什么 | 多久一次 |
|---|---|---|
| `TransferWaiter::wait`，然后 `Libtorrent::pump` | 观察下载进度 | 每个活动任务，等待最多 25 毫秒 |
| `Recovery::recover_page` | 推动暂停、继续、停止等待办 | 提交操作后，以及定期 |
| `Controls::drive_selection` | 推动选集 | 选集生效之前 |
| `Checkpoints::periodic` | 保存进度 | 按返回的时间 |
| `Checkpoints::recheck` | 重新打开后核对已有内容 | 直到返回真 |
| `Checkpoints::drive_sharing` | 执行[上传策略](../design/seeding.md#自行装配) | 改策略后立即调用，随后定期调用 |
| `Network::drive`、`announce` | 核对联网，请求跟踪器 | 按返回的时间 |
| `Files::release` | 移除后放开文件 | 返回假时稍后再试。写者和旧宿主一起被强行结束过的，不要一直重试，见[该用哪个调用](../design/crash-recovery.md#旧写者和宿主一起消失时) |
| `Watch::prune` | 清理旧事件 | 每隔一段时间 |

- **不要空转。** 用 `TransferWaiter` 等待。连续调用 `pump` 会多用十几到几十倍的 CPU。
- **一个任务卡住不能影响别的。** 每次处理一页或一个任务，不要在一个任务上死等。
- **不要在界面线程里调用。** 这些调用会访问磁盘和下载后端。
- **`recover_page` 从 `None` 开始，读到空页为止。** 某个任务出错不影响同一页的其他任务，之后单独重试它。返回的状态说明任务下一步可以做什么。
- **核对进度**用 `Checkpoints::recheck_progress` 读取，可以显示给用户。它的 `blocked_for` 表示连续失败了多久。

### 启动时

1. 打开数据库后先调用 `recover_page` 走完所有任务，弄清每个任务停在哪里。
2. 对有检查点的种子任务，用 `Files::load_metainfo` 按授权和任务编号取回元信息，用取出的字节登记新会话。旧任务须先[补上元信息](../design/crash-recovery.md#补上元信息)。正常关闭后用 `Checkpoints::restart` 重启，推动暂停和选集确认后，循环调用 `recheck`。
3. 上次被强行结束的，按[崩溃恢复](../design/crash-recovery.md)处理。有些任务要用 `restart_after_exit` 继续，或在移除后用 `release_after_exit` 释放，宿主要提供旧进程已退出的证明。[这张表](../design/crash-recovery.md#旧写者和宿主一起消失时)说明什么状态用哪一个。
4. 从备份还原的，先用 `verify_restore` 核对，再做其他事。

### 出错时

- 遇到 `Busy` 时等一会儿再试，等待时间逐次加长。
- `StalePlan` 表示情况已变化，重新读取后再决定。
- `OutcomeUnknown` 表示结果未知。用原来的请求编号重试，或先查询，不要换新编号重做。
- 遇到 `Corrupt` 或 `Unauthorized` 时停下来，保留文件，提示用户。

全部错误见[错误与限制](../reference/errors-and-limits.md)，按现象查找见[故障排查](troubleshooting.md)。

### 退出

用 `ManagedShutdown`，步骤见[运行与关闭](../design/running-and-shutdown.md)。它返回 `Pending` 时，用同一个对象再次调用。直接退出后，下次打开要多花时间核对，部分任务还需要退出证明。
