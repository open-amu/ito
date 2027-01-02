# Glossary: scheduling, subscriptions, shutdown, driver and measurement

See [naming.md](../naming.md) for the rules. "Not" lists what must not be confused.

## Scheduling, subscriptions and shutdown

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 配置、受管配置 | profile, `ManagedProfile`, `ito-profile` | One store, its files, credentials and download sessions assembled and driven by Ito | Network settings belong to an individual profile |
| 语言绑定 | `bindings`, `ito-uniffi`, `ito-bindgen`, `ito-ffi` | Optional ABI conversion and code generation adapter, packaging the managed types and methods directly | No independent facade, queue or SDK |
| 联网配置参数、确认结果 | `NetworkInputs`, `NetworkReceipt` | Checked network settings and the host's single confirmed network snapshot across the language boundary | No additional networking policy |
| 移动目标 | `mobile`, `Mobile` | Cross-compile a verified arm64 bridge against the selected NDK or Apple SDK | No hardware approval or independent exit evidence |
| 分享目标参数 | `SharingInputs` | Owned condition lists for the same checked sharing goals at the language boundary | No policy or session state |
| 单任务上限参数 | `LimitInputs` | Foreign input for optional connection, download and upload ceilings | Validate every present field with `TaskLimits` |
| 打开配置的参数 | `OpenInputs` | Database, default download root, additional roots and opening options for the platform providers across the language boundary | No foreign service implementations |
| 配置客户端 | `ProfileClient` | One principal's entry to an open managed profile | The tracker client serves a different role |
| 引擎信息 | `EngineInfo`, `info` | Version, included backends and capabilities of this managed build | No current permission to use a capability |
| 配置错误的处理 | `ErrorAction`, `ProfileError::action` | Next step for a failed call, preserving an unknown outcome | A task obstacle has a separate TaskAction |
| 修改任务设置 | `ConfigureTask`, `TaskEdit`, `TaskSetting`, `configure_task` | One versioned command for queue position, limits, file preference, sharing or the public tracker batch. Retain the original operand for receipt lookup | No change of selection or desired state |
| 调整顺序 | `QueueMove`, `QueueRank`, `queue_rank` | Move to the front, back or before another task of the same principal. Verify the rank and the latest move before admission | Cannot displace a running writer |
| 每位用户的任务上限 | `set_task_limit` | Limit output claims per principal, including draining removals | Independent of identity reservation limits |
| 受管配置选项、配置错误 | `ProfileOptions`, `ProfileError` | Host directories, key provider, resolver and the outcome of one blocking call | No session or epoch allocation by the application |
| 等待预算 | `wait_budget`, `call_until` | One deadline across all retries of a definite refusal. An explicit timeout replaces the default | No deadline authorizes a second uncertain write |
| 主动取消、已取消 | `cancel`, `ProfileError::Cancelled` | Withdraw one subscription, reader or export. Repeated calls have no additional effect. A spent rename grant can leave an unknown outcome | `ProfileError::Closed` ends profile admission |
| 受管配置关停 | `ManagedProfile::shutdown` | Stop admission once and share the final coordinator result across callers with independent timeouts | A timeout never releases ownership |
| 内部请求 | `Submission`, `issue_window`, `request_id` | Retain the same history-bound window through certain refusals of one command | A different expected version requires a fresh command |
| 选中的文件 | `requested_files` | Authorized current, pending or displaced membership in one snapshot | Highest rejected version can differ |
| 重新核对 | `recheck` | Explicit verification of selected files | Repeating a selection is a no-op |
| 请求重试 | `Parking::retry`, `take_retry` | Let the original worker consume a retry of a matching space suspension, or clear a retired read suspension | No new run intent or write permission |
| 任务受阻原因、可用操作 | `TaskBlocker`, `TaskAction` | A current obstacle and what the caller can do to resolve it | Not a durable intent change |
| 任务视图、任务状态 | `TaskView`, `TaskStatus` | One authorized projection and observations for that intent | An observation cannot grant permission |
| 当前活动、等待原因 | `Activity`, `WaitReason` | Exactly one current activity, including an automatic wait or a blocker | Not a command or a durable phase |
| 发现状态、发现问题 | `Discovery`, `DiscoveryIssue` | Tracker, DHT and PEX availability and remaining interval independent of transfer | A discovery failure can coexist with downloading |
| 流量、流量观测 | `Traffic`, `Flow` | Sampled rates and a live peer count. Flow retains the sample behind them | Cumulative bytes belong to the sharing view |
| 当前任务、当前投影 | `Watch::current`, `WatchStore::current` | The caller's authorized task and its public projection at the same committed revision, including that revision's sequence and selection refusal | Never a replay cursor |
| 损坏的传输 | `Transfer::Damaged` | A failed piece readback requires a new writer and a paused recheck | Settle issued controls and drain readers before retirement. Removal still uses stop |
| 连续损坏、连续健康观测 | `DamageWindow`, `Healthy`, `Parked::Damaged`, `TaskBlocker::Damaged` | The third damaged writer suspends automatic retries for this intent unless a replacement has stayed healthy for one minute | Count each retired writer once. Checking and repairing do not count as healthy time. A changed download intent or profile reopen clears the count. Task settings alone preserve it |
| 会话限制 | `Hold`, `Local` | What the session must resolve before more work, with a space failure scoped to one control version | Independent of the driver's transfer observation |
| 任务等待安排 | `Parking`, `Parked` | Admission outcome for the current intent or the original worker lost until shutdown | A host-facing reason never drives admission |
| 联网观察、公告结果汇总 | `RouteFact`, `Review`, `AnnounceResult` | A route can be open, waiting for its writer or restricted. Only an open route supplies discovery results | No permission to send |
| 播放请求记录、播放请求等待阶段 | `Demand`, `ReaderWait` | One per intent through queue, checking and opening. Reacquisition alone lasts only while a read waits | Not an open reader |
| 配置线程、会话线程、公告线程 | `Coordinator`, `SessionWorker`, `Announcers` | One admission owner, one pump per live session, and up to four tracker calls per profile | A worker cannot confer writer authority |
| 会话登记方式 | `RegistrationPath` | Use the current task to choose driver registration, independent exit settlement or neither | This check reserves no epoch and grants no write |
| 配置启动方式 | `Startup` | Create a new profile, open an existing one or restore a backup | Opening never creates a missing database |
| 配置线程归属 | `CoordinatorState` | One join handle temporarily held by one waiter, then one shared final outcome | A timeout returns the handle to the profile |
| 共享订阅、订阅句柄、名额 | `Watch::subscribe_shared`, `Handle`, `Slot` | One reservation on the same store with a borrowed or shared handle | No second capacity pool |
| 订阅调用 | `Access`, `Stream`, `StreamCall` | One poll or acknowledgment at a time on the managed stream | A busy stream holds no queue of waiting callers |
| 调度、预算、关停 | `Scheduler`, `Limits`, `Shutdown` | Resource limits from admission to release, and a timed exit | |
| 文件排空名额 | `DrainSlot`, `file_drain`, `wait_to_retry` | One profile workspace for manifest checks and drain. Its return can wake a retiring writer that failed to borrow it | No file custody or reservation for the awakened caller |
| 元信息字节预留 | `MetainfoReservation` | Per-profile share of the metainfo byte limit until admission or read completes | Never consumes the stop reserve |
| 绑定发送时段 | `BindingTurn` | Sharing grant, control send and checkpoint capture of one writer exclude each other | No scheduler lock while waiting outside |
| 驱动调用时段 | `DriverTurn` | One instance slot for one call, returned between polls | |
| 冷记录、槽位预留 | cold record, reservation | A task record without a transfer slot, or the act of taking a native slot at registration | Reserved capacity is not a connection |
| 会话容量 | session capacity | Transfer sessions held at once, with threads, memory and sockets | Cold records do not count |
| 会话排队 | `SessionQueue`, `QueuePosition` | Settle inherited bindings. Prefer playback to ordinary waiting work and serve cooling tasks last. Use stored rank only for ordinary ready waiters | A queue move never clears an active cooldown |
| 让位顺序 | `YieldOrder`, `SlotPressure` | Prefer an idle writer, then a stalled one. Only playback can displace another eligible download | No change of intent |
| 没有来源、再次排队间隔 | `Stall`, `Cooldown` | No increase in session payload or verified bytes for ten minutes after checking. Delay repeated displacement | Does not bar a free slot |
| 会话让位、短暂退避 | `YieldSlot`, `WaitReason::Retry` | A withdrawal names one waiting intent until retirement starts. Transient failures have their own retry deadline | A retry never asks another session to yield |
| 播放请求 | `request_reader`, `playback_member` | Temporary demand for a file in the effective choice, including repair | Does not grant a reader or skip verification |
| 任务范围、分片快照 | `TaskRange`, `Watch::partition` | Read and resume half-open task ID ranges separately | Each range has its own cursor |
| 订阅、快照、视图、游标 | `Watch`, `Snapshot`, `View`, `Cursor` | The view a caller may see and where to resume | |
| 待交付列表 | `ListRows` | Complete rows still charged to snapshot capacity until checked for delivery | Never retained between managed polls |
| 订阅预留 | `watch::Reservation` | The slot, grant and cancellation before an initial list or while replacing an expired cursor | No position until every page has been reconciled |
| 扫描水位、裁剪下界 | `scanned`, `retained_after` | Scan progress and oldest resumable point | |
| 订阅批次、持久变化、状态更新 | `Batch`, `Projection`, `Latest` | Ordered durable changes and up to 64 disposable observations | Only durable changes advance a cursor |
| 列表更新、完整列表、变化的行 | `ListUpdate`, `Full`, `Changed` | Replace the whole managed list or overwrite complete task views in delivery order | The subscription keeps the cursor and acknowledges on the next call |
| 最新任务状态 | `Recent`, `Latest`, `Delivery` | Bounded per-profile observations, coalesced by task, rate limited separately for each subscription | No registration, wakeup or database write on publication |
| 拉取、最近的持久批次 | `poll_batch`, `latest_batch` | Poll and then borrow the latest authorized result after checking transient visibility | No duplicate delivery after timeout |
| 状态筛选、状态筛选键、可见状态 | `visible_statuses`, `StatusKey`, `VisibleStatus`, `STATUS_ROWS` | At most 64 transient observations checked together against the current grant, subscription range, task, execution, control version and task revision and paired with their exact public rows | A newer seal supersedes an observation even under the same intent |
| 关停驱动、已停写声明、关停凭证 | `ShutdownDriver`, `StoppedWriter`, `ShutdownProof` | After the driver confirms closure, the host takes the drain lease itself and checks the last checkpoint | Not a substitute for a removal's stop obligation |
| 准入检查 | `AdmissionGuard`, `seal_after` | Checks command admission and send grants around the shutdown preflight | A queued reservation is not a right to run |
| 句柄刷盘 | `sync_pins` | A native flush fence on the original descriptors. Force fresh path checks before further payload I/O | Cannot authorize checkpoints, possession or a clean close |
| 受管关停 | `ManagedShutdown` | After sealing admission, verify stop, binding and checkpoint per group | Changes no user intent |
| 单调时钟、时间原点 | `MonotonicClock`, `ElapsedClock`, `TimeOrigin` | Readings from one origin in one process | Never compared across executions |
| 推动步骤 | `plan_drive`, `DriveStep` | Pick one call or the longest safe wait from a session's current facts and monotonic time | Grants no authority to call a writer |
| 推动动作、推动结果 | `DriveAction`, `DriveOutcome` | One kind of work and its completion, retry, continuation or next interval | Retry includes a busy resource and an unfinished stop |
| 文件审计退避 | `AuditRetry` | Space repeated audits of the same pins independently of control inspection and gateway cleanup | Does not delay a consuming close |
| 推动时间表、轮次、退避 | `DriveSchedule`, `Round`, `Backoff` | One session's turn order and earliest retry per action | Notifications start a round without advancing retries |
| 推动优先级、动作计时、到期时间 | `DrivePriority`, `ActionTimer`, `Due` | How to choose among eligible actions and how long the rest must wait | Longest overdue first within a priority |

## Driver and native bridge

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| libtorrent 驱动 | `Libtorrent` | Dispatch, inventory and control owned by the original session | A native ID does not replace the binding lifetime |
| 下载名额 | `Session::MAX_DOWNLOADS`, `ITO_LT_MAX_SESSIONS` | Shared bound for download sessions, writer registrations and active download announcements | A read-only owner cannot register a writer |
| 做种会话 | `SessionKind::seeding` | One reserved native place per process for a read-only owner of completed public torrents | No access from a download handle and no writer authority |
| 原生会话、原生告警、告警页 | `NativeSession`, `NativeAlert`, `AlertPage` | One native session in the process, alerts copied by page, loss epochs reported | A handle slot is not a task identity. Hold no upstream borrow |
| 原生错误 | `NativeError` | Error of one bridge operation, translated by the driver | Never crosses an engine port |
| 原生槽位 | `TorrentSlot` | Registration holds an empty session. Dispatch loads the torrent into it | No create call without capacity |
| 种子元信息、内容标识核对 | `TorrentMetainfo`, `TorrentHashes`, `inspect_metainfo` | Native file layout and full info-hashes without creating a session | A tracker topic alone is not a v2 identity |
| 必需的分片层 | `has_required_piece_layers` | Offline loading requires a piece layer for each v2 file spanning multiple pieces | Missing layers leave the content identity intact |
| 受管种子会话、种子布局 | `TorrentSession`, `TorrentLayout` | One native session per known metadata, read back after setting priorities | Torrent paths never reach the file system |
| 分块证明 | `BlockProof`, `PieceRead` | The synchronous read supplies bytes for SHA-256 block digests from a complete, successful piece verification | Re-read every overlapping block before copying a slice |
| 磁盘请求、受管磁盘 | `DiskRequest`, `ManagedDisk` | Take native disk requests in order, run them on pinned handles, return the result | Coverage is separate from verification |
| 等待暂停刷盘 | `TicketPolicy::Pause`, `service_with_flush_retry` | Keep the original data-free flush ticket while an issued pause awaits a successful sync | Never resend a control or retain a data buffer |
| 重验磁盘请求 | `RecheckTickets`, `service_with_recheck_retry`, `pending_ticket` | The paused picker can wait on one outstanding read, write or flush through the installed pins | Never replay a completed ticket, an uncertain operation or the piece submission |
| 上传读取被拒 | `service_with_upload_refusal` | A refused read or an unverifiable file closes the upload grant before the empty reply | No bytes reach a peer. A short read through verified pins or a hash mismatch still requires a recheck |
| 延后报告的磁盘错误 | `tickets::Deferred` | The owner reports a drain error on the next turn. Denied payloads with synced pins and unavailable disk requests retain their distinct causes through retirement | Failed uploads revoke the grant independently |
| 磁盘作业预算、接收准入 | `JobBudget`, `ReceiveGate`, `ReceiveLimits` | Credits per job kind, checked before the picker writes, with limits verified at construction | A hard refusal precedes picker admission even if the peer ignored pressure |
| 受管写入、受管载荷组 | `ManagedWrite`, `ManagedPayload` | The writer installs or drops the whole group and accesses it by identity and offset | The driver depends on no concrete file system |
| 原文件读错 | `Deferred::Unreadable`, `unreadable_at_close` | An ordinary piece read still failed between successful audits of the original pins. The owner preserves the execution through unsealed closure | Counts once at durable handoff. A failed path audit, a busy request and a write failure give no such evidence |
| 传输中断 | `Transfer::WaitingForFiles`, `Transfer::Interrupted`, `interrupted_transfer` | A failed disk ticket stopped the native worker. Audit the original pins before automatically handing off the same selection. A new unsent choice can leave a missing payload behind | An ordinary retryable file audit leaves the worker usable |
| 等待释放空间 | `Transfer::WaitingForSpace`, `TaskBlocker::DiskFull` | Preserve the original writer on an output space error. New intent or close can retire it after a fresh sync | A successful path audit alone cannot resume a failed write |
| 改选中断 | `ActionState::InterruptedSelection` | A denied disk ticket during verification of the installed choice still permits a separately granted stop | Neither confirmation nor refusal of the selection |
| 分片提交状态、驱动观察 | `PieceState`, `Observation` | Progress of a whole local piece, and alert gaps | Not permission to read |
| 需要复检 | `needs_recheck` | At least one piece failed its readback in this session. The host schedules a paused recheck | Independent of `checked`. Clearing it does not prove completion |
| 裸驱动、受管传输、宿主推进 | bare, managed, `pump` | Pinned libtorrent called directly, the same driven by Ito, and the host call that handles notices and returns observations | The owner also serves disk requests alone. "No host pumping" means only that the host never calls `pump` |

## Measurement

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 有效吞吐 | goodput | First-time verified payload divided by the sampling window | No retransmits, control traffic or local rechecks |
| 环回吞吐 | loopback throughput | Verified payload per second of a fixed sample over loopback | Diagnostic until collected under the formal procedure |
| 文件身份复核 | identity renewal, `file-reopen` | Discard the previous path audit before a second managed block | The data handle remains pinned. Reacquisition is measured separately |
| 基线系列、测量会话、轮组 | baseline series, measurement session, round group | Runs on one system and toolchain, one interleaved batch, and the inseparable pairing of all paths in a scenario | Not a driver session |
| 配对比值、相对中位绝对偏差 | paired ratio, relative MAD | Ratio of two paths within a group, and spread divided by the median | The median of ratios is not the ratio of medians |
| 平滑发送、最短发送间隔 | paced, `min_gap_ns` | A fresh block interval after each completed send, even after a stall | No accumulated credit |
| 发送载荷、重复载荷 | `payload_bytes`, `duplicate_bytes` | Sent block bytes, and received bytes above the complete file after both counters agree | A cancelled request need not deliver any bytes |
| 首次读取、拖动、后续顺序读 | first read, seek, sequential read | Time each call through delivery of verified bytes at the requested offset | Buffer consumption and reader opening have separate clocks |
