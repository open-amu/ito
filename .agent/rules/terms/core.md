# Glossary: tasks, writers, control and commits

See [naming.md](../naming.md) for the rules. "Not" lists what must not be confused.

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 任务 | `Task`, `TaskId` | One user goal. IDs are never reused | |
| 应用任务编号 | `HostTaskId` | Application-chosen UUID scoped to a profile and principal, retained through release and restore | Independent of the engine task ID and internal request |
| 添加、添加选项 | `add`, `AddOptions`, `AddReceipt`, `AddInput`, `AddStore` | One admitted creation with original file choice and starting intent, identified by the host | No separate select or pause command |
| 初始意图 | `Start` | Run or remain paused on creation | A pause command is a later change |
| 执行 | `Execution` | One ownership period of a task, with generation and session | |
| 会话 | `Session` | One session of a backend instance: instance plus instance epoch | Not "instance" |
| 配置编号、配置标识 | `ProfileId`, `ProfileIdentity` | The same profile owns its database and registered roots. Startup can require an expected identity | Not a grant |
| 每任务会话、登记会话 | `per_task`, `registration_session` | Derive one instance from each new task ID. Keep the recorded session for a pending create, otherwise advance the same instance | A registration alone grants no writer |
| 存储世代、会话世代 | `StoreEpoch`, `InstanceEpoch` | Database history, and lifetime of a backend session | Never a bare "epoch" |
| 尝试 | `Attempt`, `CreateAttempt` | One delivery of a create action. Numbers only grow | |
| 派发 | `dispatch` | Commit the right to send, then call create once | |
| 可派发 | `is_dispatchable` | Task state allows a new create attempt, including a pending full check while paused | A fresh attempt number, claim and commit are still required |
| 写者 | `Binding`, `BindingId` | One verified writer lifetime | A native ID is not a writer identity |
| 退役、退役证明 | `retire`, `Retire`, `RetirementProof` | End one execution after verified shutdown or independent exit. Carry the entire claim to an unsent successor | Never implies release or a create grant |
| 退役时待确认的暂停 | `RetirementPause` | An installed picker was flushed behind the shutdown fence while the user pause was still unobserved | Never proves closure or settles a control grant |
| 未封存退役 | `retire_unsealed`, `UnsealedWriter`, `RetirementProof::Unsealed` | Verified closure without a usable final checkpoint. Keep every claim and require full recheck | Cannot certify a checkpoint or an ordinary shutdown proof |
| 写者退役 | `RetirementStore`, `Retirements` | Atomic retirement under exclusive custody and the worker collecting its proof | Retirement does not confirm a pending choice |
| 写者集合 | `Writers` | Latest delivery, current, quarantined and historical writers, pause observations and post-restore verification of one execution | An empty set does not prove there is no writer |
| 占用 | `Claim` | Exclusive reservation of one output | |
| 意图 | `intent`, `Desired` | What the user wants: running, paused or removed | |
| 命令 | `Command`, `Create`, `Pause`, `Resume`, `Remove`, `Select`, `Recheck`, `ConfigureTask`, `check_command` | A request to create a task or change its intent, selection, check request or settings. Resolve authorized replay before testing the current version | Acceptance alone grants no driver action |
| 控制版本 | `ControlVersion` | Optimistic concurrency version of user commands. Name from the durable format | Not writer control |
| 修订号 | `Revision` | Advances once per durable projection change | |
| 控制 | `control`, `ControlEffect`, `Action`, `Controls` | Pause, resume, stop or commit a selection on one writer | Not a user command |
| 继续 | `resume` | The user sets intent back to running, or a writer continues | Not 恢复 |
| 证据 | `CreateEvidence` | A driver fact about one create attempt | |
| 应答 | `Report`, `reply` | A driver fact about one control action | Not evidence |
| 封存清单、子写者、槽位 | `Outcome::Stopping`, `Child`, `slot` | Children sealed by a stop, numbered from zero in lifetime order. Set, total and slots never change | Progress does not change identity |
| 停止分页请求 | `StopPageRequest` | First slot and page size of one stop or lookup | The page budget does not limit the sealed total |
| 清点、清点凭据 | `inventory`, `claim_inventory`, `InventoryTicket` | Read-only lookup of one create attempt under a ticket | The claim order is `serial`. "Lease" is for files |
| 会话登记 | `SessionRegistration`, `Reserved` | Exclusive custody of an unused successor identity for the exact history, download and manifest | Attests neither the predecessor’s exit nor the ability to start a writer |
| 会话退出证明 | `SessionExit` | An independent survey confirms that the original session exited and covers every writer. Bound to the store history, one original writer or the exact unanswered attempt, and a higher epoch of the same instance. Custody and claim are rechecked at commit | |
| 宿主排他锁 | `HostLock` | An exclusive Unix file description explicitly unlocked on handoff by the acquiring process | No early unlock on death or descriptor loss |
| 进程寿命锁 | `ProcessLock`, `after_execution_exit` | An in-process backend's host holds a separate lock across store closure. Only executions covered by the same lock file since its creation can qualify for an exit survey | `ProfileLock` guards the open database only |
| 锁记录、覆盖下界 | `Stamp`, `floor` | Persist the last excluded execution number and the identities of the profile, volume and both files | A new proof must cover the exact execution |
| 随机标记 | `mark`, `process_lock` | A random value shared by the database and its lifetime lock for one continuous range of covered executions | File numbers can be reused |
| 进程身份、系统启动标识 | `ProcessIdentity`, `boot`, `pid`, `start`, `pid_namespace` | A process in one boot and process ID namespace, with its start time | Never identify a process by its number alone |
| 启动时钟偏移 | `boottime_offset_ns` | Signed nanoseconds added to the Linux boot clock in the observer's time namespace | Only compare process start ticks at equal offsets |
| 持有者状态、已释放 | `OwnerState`, `Released`, `Alive`, `Gone`, `Unknown` | A live owner prevents open. `Unknown` supplies no process evidence. Release requires an orderly handoff or cancelled startup | Losing a descriptor does not prove exit |
| 退出对象 | `ExitTarget` | What the exit covers: a confirmed binding or an unrecorded create attempt | An exit does not prove that the create had no effect |
| 查询 | `inspect` | Read-only lookup of one control action | |
| 隔离 | `Quarantined`, `quarantine` | Contradictory writer evidence for one attempt | |
| 历史写者 | `historical` | A writer discovered on a retired attempt | |
| 冻结 | `is_frozen()` | Quarantine, a historical writer, or a pending post-restore check | |
| 重建 | `rebuild_*` | Rebuild a snapshot from durable facts. Authorizes no external call | Not restore |
| 备份连接 | `backup_reader` | Read-only connection opened with the store for live backups | Only backups wait for one another on it |
| 还原 | `restore`, `activate_backup` | Activate a backup and rotate the store epoch | Not 恢复 |
| 被替换的数据库 | `Displaced` | Current database and its journals kept across restore, even if the old store epoch cannot be read | A readable foreign profile prevents replacement |
| 核实 | `verify_restore`, `survey` | Prove with an independent survey that the restored writers are complete | |
| 还原核对 | `restore_review`, `RestoreReview` | Data shown to the host for one restored history and watermark | Returning it requests fresh checks and supplies no authority |
| 还原盘点 | `RestoreInventory`, `restore_inventory`, `check_containers` | Evidence from the clean displaced store, lifetime reservation and registered roots during the restoring open | Never recover it from the restored database alone |
| 持锁进程退出核对 | `ExitReview`, `exit_review`, `verify_exit` | One task, exact attempt and prior lifetime holder awaiting independent observation on this opening | The holder may be later than the writer |
| 进程启动时间 | `HolderStart` | Native process start stamp with its platform time base | Linux ticks are relative to boot |
| 退出核对记录 | `exit_reviews`, `verified_at` | Diagnostic time and scope of the positive reobservation | No grant or proof on a later open |
| 恢复 | `recovery`, `Recovery` | Paged inventory, control progress and release after a restart | Only recovery |
| 释放 | `release` | A removed task gives up its claim and keeps a tombstone | |
| 计划、写入、入口权限 | `CommitPlan`, `Write`, `WriteAuthority` | A change with preconditions, the write that commits with the projection, and the transaction entry allowed to commit it | |
| 领域错误 | `DomainError` | Why a domain input, evidence or transition was refused. Kept as `PlanError::Domain` by the engine | |
| 输出空间不足 | `StoreFailure::OutputFull` | A file write or sync ran out of space. Some bytes may have changed | `Full` reports a rolled back store transaction |
| 其他活跃绑定 | `OtherBindings` | Confirmed, plainly waiting, or physical proof lost | Only "all confirmed" allows a new activation |
| 命令附件 | `Command::requires_attachment`, `prepare_trackers`, `commit_trackers`, `submit_trackers` | File choices require their file input. Tracker edits require the authenticated batch, including an explicit clear | A command header cannot confirm replay on its own |
| 回执、请求窗口 | `Receipt`, `WindowId` | The admission record, and the time limit for first admission | |
