# Glossary: files, selections, playback, checkpoints and sharing

See [naming.md](../naming.md) for the rules. "Not" lists what must not be confused.

## Files

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 删除授权、删除清单 | `deletion`, `DeletionReview`, `Consent`, `deletion_review`, `delete`, `deletion_status`, `DeletionStore`, `Deletion` | A separately confirmed removal bound to one control version and complete allocated set | Ordinary removal never deletes payloads |
| 隔离和清理 | `DeletionMember`, `DeletionRecord`, `DeletionId`, `DeletionKey`, `DeletionPhase`, `DeletionPlan`, `DeletionFiles`, `DeletionLocation`, `reconcile_deletion`, `open::isolate`, `open::erase` | One recognized object after release, issued individually under a fresh exclusive drain, with independent inspection after interruption | Unknown objects and changed names cannot inherit a grant |
| 导出副本 | `export`, `Export`, `ExportStore`, `ExportSource`, `ExportRecord`, `ExportPlan`, `ExportGuard` | One destination for one verified file under the original grant and claim | Never a transfer of the original |
| 导出核对 | `ExportDecision`, `reconcile_export`, `ExportSlot` | One admitted inspection chooses whether to issue, confirm or report an existing copy | Never repeat an issued rename |
| 导出阶段 | `ExportPhase`, `ExportStatus`, `Prepared`, `Publishing`, `Published` | Durable preparation, single publication right and verified result. Repeat calls inspect the same destination | A receipt alone cannot prove readability |
| 导出目标、暂存文件 | `open::publication`, `ExportTarget`, `ExportStage`, `ExportStage::cancel`, `ExportProof`, `ExportDestination`, `ExportLocation` | A pinned parent with a no-replace leaf, a unique sibling and its independently checked length, identity and digest | A name or a hash alone cannot identify the file |
| 种子、种子标题 | `Torrent`, `TaskTitle` | Parsed input and the bounded display name retained after release | No authority over a path |
| 文件选择、首次选集 | `FileChoice`, `InitialSelection` | All payloads or explicit file IDs in canonical order, admitted with creation | The first group is pending until read back |
| 清理后的文件名 | `TorrentNames`, `FileName`, `names`, `clean`, `canonical_encoding` | Portable title and relative names in native payload order, decoded from the canonical charset label when needed | Padding has no user file |
| 句柄余量、同时打开的文件 | `OPEN_FILES`, `OpenFiles`, `file_headroom`, `configure_files` | Platform hot-handle limit per group and the shared surplus across output roots | No member or boundary limit |
| 预留、首次建文件 | `MaterializationStore`, `materialize`, `SavedFile::inode` | Confirm a stamped empty object under the live claim before writing bytes | No replacement of a confirmed member or permission to follow a foreign name |
| 保存名、实际位置 | `SavedFile`, `saved_path`, `missing`, `PayloadNames` | A relative spelling and optional confirmed native object number under the registered output root. The application sees the absolute path when it fits | Never an alternative to the stamp or permission to follow a new writer |
| 保存目录 | `register_lineage`, `register_downloads`, `open_downloads`, `UnsupportedLayout`, `create_hidden_file`, `create_hidden_directory`, `payload_units` | Create only the final private component on first use. The output root bounds the usable path length | A lost registered root must not be replaced |
| 外部路径长度 | `Root::fits_output` | An observed relative name fits the native absolute path limit with the current root | No permission to open or replace an object. An overlong path does not prove absence |
| 同目录查找 | `entries`, `locate` | Walk one pinned directory for a renamed member, checking the original identity | No recursive search or trust in the name |
| 重名 | `collision_key` | Conservative component comparison before assigning suffixes | The filesystem can admit fewer names |
| 文件条目、文件进度 | `FileListing`, `LocatedFiles`, `file_listing`, `FileEntry`, `FileProgress`, `file_progress` | Display metadata and verified bytes in each selected file | Absence of a sample is different from measured zero |
| 卷标识 | `VolumeId` | File system UUID and subvolume ID where present | Independent of the current device number |
| 磁盘序号 | `diskseq` | Linux sequence assigned to a disk attachment, shared by its partitions | Comparable only within a boot |
| 磁盘标识 | `DiskIdentity` | Complete ordered set of filesystem device numbers and their disks' sequence numbers | A Btrfs subvolume's synthetic device number cannot identify its disks |
| 创建私有目录 | `create_private_directory` | Create one empty directory for application state or a future managed root | No owner seal or registration |
| 保存目录组、默认保存目录 | `OutputRoots`, `OutputRoot`, `RootInspection`, `InspectedRoot`, `ProfileOptions::additional_roots`, `AddOptions::output` | One default and up to seven additional private download directories. Bind each new task to one registered root by its manifest identity | Never route an existing task by current order or by a path alone |
| 清单头、占用的根 | `ManifestHeader`, `manifest_header`, `Registration::Downloads`, `check_claimed_roots` | Root token and target count for routing and admission. Every live claim needs its original registered root | No permission to read or write |
| 受管根、对象令牌 | `FileRoot`, `FileIdentity` | A directory the host may manage, and the durable object token | Verify a token with volume, object and ownership stamp |
| 容器、清单、目标、产物 | `Container`, `Manifest`, `Target`, `Artifact` | The private directory and every file one execution may touch | |
| 文件占用、写租约 | `Files`, `WriteLease` | Reserve the group per execution and hold handles while authorized | |
| 写句柄、读句柄 | `WriteHandle`, `ReadHandle` | The driver holds the whole write group. A read handle pins a payload or a whole read group | A writer is a binding |
| 固定文件长度 | `payload_length`, `boundary_length` | Length on the held or identity-checked reopened handle, zero for an uncreated reservation. Audit all pins after collecting a run past EOF | Unknown length requires a read. Length never proves possession |
| 原文件核验 | `check_pins` | Audit the base and installed group against the original pins without transferring data | A successful audit cannot certify closure |
| 排空、排空租约 | `Drain`, `DrainLease` | Exclusive group lock after every handle is gone. The release commit rechecks group and stop proof | |
| 等待文件组审计 | `GroupClosure`, `try_close_for_retirement` | After sync and writeback join, retain the original pins for another audit if the root is unavailable | Never grants another transfer or proves closure |
| 等待原文件组锁 | `is_lease_pending` | A failed check of the registered output root or original group lock can suspend work on the same pins | A scheduling hint only. Never authorizes a transfer, seal or release |
| 文件组关闭结果 | `ClosedGroup`, `MissingMember`, `ChangedPaths`, `close_for_retirement` | After syncing and closing original pins, distinguish verified, missing and changed names under the original lease | Neither a checkpoint nor a release grant |
| 文件组规模 | `GroupSize` | Counts of support files and layout slots, read before allocating | Grants no file access |
| 载荷定位读写、边界定位读写 | `read_payload_at`, `write_payload_at`, `read_boundary_at`, `write_boundary_at` | Transfer a full range at an offset on held descriptors | Reading back does not prove the range was verified |
| 撤销路径审计缓存 | `invalidate_payload_audit`, `invalidate_boundary_audit` | Discard a single pin's cached path check before reading retained bytes | Never reopens a writer or supplies fresh evidence by itself |
| 载荷准备锁、载荷持有状态 | `PayloadGuard`, `PayloadCustody` | Exclude directory handover while preparing. After a restore, verify that the writer dropped the old group | A pause does not prove the old group is gone |
| 载荷目标、载荷租约 | `Payload`, `PayloadLease` | Newly reserved files in the same container, and the pins of the group | The initial support group is never rewritten |

## Content and selection

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 内容清单、清单标识、文件标识 | `FileManifest`, `ManifestId`, `FileId` | Immutable content layout and stable file identities in it | Not the physical `Manifest`. A driver index is not a file identity |
| 布局条目、载荷区段 | `LayoutEntry`, `FileSpan` | Payload or padding in content order. Only payload is selectable | Padding takes offsets but has no identity |
| 选集、选集版本 | `Selection`, `SelectionVersion` | Files chosen from one content manifest and their concurrency version | Separate from control version and revision |
| 提交选集、选集输入 | `Select`, `SelectionInput` | Command header with a verified layout and target set | Not a driver confirmation |
| 选集依据、派发前选集 | `SelectionOrigin`, `before_dispatch`, `Task::rebuild_preselection` | The first choice may use the stored content identity before a binding exists. A bound choice uses the writer's verified layout | Accepting a choice grants neither dispatch nor payload access |
| 派发前改选 | `replace_before_dispatch`, `superseded` | A paused task can replace an explicit choice before the first dispatch. Earlier versions keep their own receipts and claims but cannot receive priority readback | Neither a rejection nor a confirmation |
| 待放回的文件 | `DeliverySnapshot::displaced`, `displaced_files`, `dispatch_returned` | Last choice refused before a send for missing files. A successor with no newer choice can inherit it after the files return | No grant for the previous execution |
| 继承选集 | `Stage::Inherited` | A retired writer's files remain the default for its unsent successor. Its first explicit choice or first dispatch fixes the new execution's initial version | No new user command or priority readback |
| 文件先后、先下载 | `FilePreference`, `prefer_files`, `inspect_preferences` | Raise the baseline for pieces of a subset of the current selection, below playback deadlines | Never changes selection, completion or access |
| 选集状态 | `SelectionStatus`, `SelectionKey` | Pending or confirmed. The key is manifest ID plus version | A `Select` control only sets priorities and cannot open the payload barrier |
| 选集历史、选集拒绝 | `SelectionHistory`, `SelectionRejection` | Last accepted version and the still valid confirmation. A rejection only withdraws the pending choice | An unknown result is not a rejection |
| 选集受理 | `SelectionStore`, `SelectionAdmission` | `Files::select` verifies choice and receipt at the claim boundary | The header alone is not admissible |
| 改选需暂停 | `PauseRequired` | The old choice stays valid. Confirm a pause, then submit a new version | Only for an explicit refusal |
| 选集控制 | `SelectionControlStore`, `SelectionDriver` | `Controls::drive_selection` hands pinned payloads to the original writer | `SelectionRequired` is only a scheduling hint |
| 等待安装载荷组 | `PayloadInstallation`, `try_install_payloads` | The original selection grant retains its candidate pins while path audits are unavailable. No payload access before installation and readback | Never issues another priority change |
| 载荷组交接 | `PayloadExchange`, `prepare_exchange` | Finish fallible audits before the first picker change. The original owner can install the checked pins immediately on acceptance | Neither a readback nor permission to transfer |
| 取消未安装载荷组 | `try_close_uninstalled`, `Refusal` | A refusal or superseding stop retains the unused candidate until verified closure | Uninstalled pins never add a writer lifetime |
| 选集确认、内容完成度 | `ConfirmedSelection`, `Completion` | Full priority readback for the current choice, and the verdict on its pieces and the whole manifest | A complete selection can still omit pieces of the download |
| 选集进度 | `SelectionProgress`, `progress` | One completion verdict with verified and wanted logical bytes for the same selection and bitmap | Includes each selected piece once, even across file boundaries |
| 字节范围、分片映射、分片切片 | `ByteRange`, `PieceMap`, `PieceSlice` | Half-open byte range and its cuts into pieces | A mapping proves neither verification nor visibility |

## Playback

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 播放授权、播放来源 | `PlaybackStore`, `PlaybackGrant`, `PlaybackSource`, `PlaybackInput` | Caller, writer binding or writerless execution, choice and file coordinates of one read decision | Recheck before delivery |
| 只读文件组 | `ManagedRead`, `ReadGroup`, `read_group`, `direct_files` | Shared custody of a selection and its base that excludes every writer and drain | Physical custody alone cannot authorize delivery |
| 直接播放、整片校验 | `Direct`, `direct_playback`, `inherited_coverage`, `PieceVerifier`, `PieceHashes`, `verify_piece`, `V2Piece` | An unsent writerless successor can audit a selected file covered by its inherited seal. Verify whole logical pieces against stored metainfo | Never trust an unauthenticated piece layer |
| 分片布局、分段去向 | `Routes`, `Destination`, `Transfer`, `Slice` | Map a logical piece to selected payloads, the boundary file and virtual padding | Only padding can be synthesized |
| 完成记录失效 | `invalidate_completion`, `InvalidateCompletion`, `WriteAuthority::Playback`, `completion_invalidations` | Withdraw inherited completion after verified damage under the original playback grant | No change of user intent |
| 播放范围限制 | `PlaybackLimit` | A window exceeds the supported bytes, pieces, piece length or index | Waiting cannot fix it |
| 播放调度、读者 | `Playback`, `ReaderId` | Readers of one task and caller, sharing piece demand | One window per reader |
| 播放读者、读取结果 | `PlaybackReader`, `ReadStatus` | One selected file under a fixed grant and intent, and the outcome of filling the caller's whole buffer | Timeouts never deliver a prefix |
| 读租约期限、续期 | `LeaseDeadline`, `Lease`, `ReaderLease` | Successful delivery extends a worker's physical lease. An idle handle can acquire another lease after validation | Idle handles do not pin files indefinitely |
| 播放读者已关闭 | `ProfileError::ReaderClosed` | Only this reader or playback group ended. Recheck the task before opening a new reader | The profile can still serve requests |
| 播放线程、播放读者登记表 | `PlaybackWorker`, `Readers` | At most one playback owner per active task, notified after transfer observation | The session alone waits on its driver |
| 播放登记、线程状态 | `PlaybackRegistration`, `WorkerSlot` | The writer or direct source and its idle, live or failed worker | A failed thread cannot restart in place |
| 播放组、播放等待、播放请求 | `Group`, `PlaybackWake`, `ReadRequest` | One task, caller, control version and selected group, a shared wake signal and a whole range per reader | The worker never takes the application buffer |
| 读取调用、请求通道、读取回复 | `ReadCall`, `Requests`, `ReadSlot`, `ReadReply` | One active read through copy, one replaceable slot per lease, a private reply per call | A cancelled reader leaves siblings alone. Late replies cannot fill another call's buffer |
| 播放交付、交付缓冲区 | `poll_owned`, `OwnedRangeStatus`, `PlaybackBuffer`, `copy_to_unless_cancelled` | Transfer one verified window with its reservation until consumption or drop | Check the original grant and cancellation again at consumption |
| 配置订阅 | `ito_profile::Subscription` | One principal's owned pull stream, independent of the client but bound to the original profile and grant | No extra polling thread |
| 播放窗口、读票据 | `WindowGeneration`, `ReadTicket`, `RangeStatus` | One generation of a range and its delivery, gap or timeout | In memory only, not the admission window |
| 原生片读取 | `PlaybackDriver`, `PieceRequest`, `ReadId` | Native reads shared by piece within one binding and choice. IDs grow within the process | Never exposes neighbouring files |
| 限时分片、取消轮次 | time-critical piece, cancellation round | Adding a missing piece to an empty deadline set schedules a pass over outstanding ordinary requests | A pass can cancel zero or more blocks |
| 重复请求字节、取消浪费字节 | repeated request bytes, cancelled waste bytes | Bytes requested again for the same block, and received payload discarded as `piece_cancelled`, respectively | A repeated request need not waste any payload |
| 重复载荷 | `duplicate_bytes` | Bytes actually received again at the same block coordinates across suppliers | Can include late or end-game blocks, even without playback |
| 完整读回、轻量收取 | `readback`, `collect` | The first verifies playback conditions behind a session fence. The second takes alerts and reports whether the last verification still holds | A collection grants nothing |
| 载荷固定暂不可用 | `PayloadPinUnavailable` | Pinning failed for now. The host backs off by key | Neither a send right nor a refusal |

## Checkpoints and restart

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 检查点、检查点驱动、检查点存储 | `Checkpoint`, `CheckpointDriver`, `CheckpointStore` | Candidate bitmap, owner and counters saved by the original execution | Does not prove that a new execution holds a piece |
| 选集采样 | `PickerSample` | Completion, filtered piece coverage, read health and cumulative network payload from one observation | Never a read or sharing grant |
| 已核验字节、目标字节 | `VerifiedBytes`, `verified_bytes`, `wanted_bytes` | Live or last sealed coverage in whole pieces including padding. The separate recheck count includes missing candidates | Independent of network traffic |
| 已记录的选集进度 | `recorded_progress`, `rebuild_selection_progress`, `Task::progress`, `Checkpoint::progress` | The last seal's selection progress. A refused change can reveal it again. `Task::completion` and `Checkpoint::completion` return the verdict alone | Never evidence of current possession, readability or upload eligibility |
| 交接时的完成度 | `RetirementCompletion` | Preserve the last applicable result through a verified handoff or discard it after a failed audit or a contradicted recheck | No authority to carry a result across an unsealed retirement |
| 检查点采集、复检候选 | `capture`, `candidates` | Sample possession on the current binding, and read the named record after a handover | Candidates depend on the choice and on the bitmap meaning |
| 检查点序号、检查点入口 | `CheckpointSerial`, `Checkpoints` | Ordered commits of one execution, and the runtime entry | Not a task revision |
| 驱动格式指纹 | `DriverFormat` | The driver's name for the bitmap meaning. Decides what a restart rechecks | Separate from the record version, bridge ABI and driver build |
| 重启、重启写入 | `restart`, `Restart` | Create a new execution in a new session of the same instance once the old writer is proven stopped. Task and file identities stay | Not recovery, restore or resume |
| 复检、复检范围 | `recheck`, `RecheckScan`, `priority` | The new writer checks candidates on pinned files within a turn budget. It may prioritize pieces covering a requested file after settling pending work | Playback of that verified file never skips the remaining scan or resumes transfer |
| 复检位置 | `RecheckCursor`, `restart_cursor` | The driver's ordinary position, pending priority submission and settled pieces outside that prefix. A replacement worker resumes the same picker without a second submission | A settled piece may be missing |
| 复检期间的播放 | `check_recheck` | Before opening, require the current paused picker to confirm possession of all pieces overlapping this selected file. Require per-piece readback again at delivery | Never releases the scan or authorizes network activity |
| 复检结果、停止原因 | `RecheckPage`, `RecheckStop` | Settled prefix, missing bytes and reason for yielding. A refusal leaves the first undecided candidate for retry | The worker measures progress from its own candidates |
| 正在核对的片 | `Submission::Hashing`, `write_candidate` | One paused submission whose write tickets establish coverage for independent hash reads | No exemption for a later transfer of this piece |
| 复检进度、复检阶段 | `RecheckProgress`, `RecheckState` | Time, logical bytes and blocking reason of the current worker | Grants no reads, sharing or skipped checks |
| 定期采集、推迟采集 | `periodic`, `Periodic::Deferred` | Coalesce captures per binding within the profile scheduler. Explicit flushes are separate | |

## Sharing

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 分享统计缺口 | `SharingGaps`, `SharingStats::with_gap` | Uncertain intervals for download, upload and time, kept separately | |
| 待继续分享 | `DeliverySnapshot::sharing_due` | A completed task needs a session because its current policy and last verified totals allow more sharing | Grants neither an upload nor a skipped recheck |
| 分享目标、分享统计 | `SharingGoal`, `SharingStats` | Stop conditions, and totals and active time attributed to writer sessions | A lower native counter starts a new baseline. Unknown intervals are not counted |
| 分享条件、分享判断 | `SharingCondition`, `SharingDecision` | One threshold, and the result of evaluating the goal | Advice to stop does not prove the writer stopped |
| 分享率待核实 | `SharingDecision::HoldForRatio` | No reliable denominator or a gap in history. Hold until an explicit decision | Neither reached nor stopped |
| 分享样本、分享时段 | `SharingSample`, `SharingInterval` | Attributed native counters, and validity between two samples | Active endpoints do not prove an active interval |
| 计量基线 | `MeterBaseline` | Totals plus whether the last interval was drained | Draining closes the last interval only |
| 分享策略、分享动作、分享应答 | `SharingPolicy`, `SharingAction`, `SharingReply` | Eligibility per execution, durable grant, and verification of the original action | Pause, reselection and shutdown all revoke |
| 分享规则、分享指令、分享授权状态 | `SharingRule`, `SharingDirective`, `SharingStatus` | Combined goals, the policy or grant write, and its durable fact | Matched by history, binding, choice and checkpoint serial |
| 分享驱动、分享存储 | `SharingDriver`, `SharingStore` | Carry the grant to the real writer and verify it, and keep policy and grants | Do not infer the end of sharing from a finished download |
| 设置分享策略 | `TaskEdit::Sharing`, `TaskSetting::Sharing`, `Checkpoints::configure_sharing` | A managed settings command can change policy before dispatch. An independent host can still configure a checkpoint | A host checkpoint setting cannot override an accepted task policy |
| 分享策略意图 | `SharingIntent` | Canonical fixed-width command value retained across reopens and backup activation | Never a send right |
| 任务详情 | `TaskDetails` | Bounded join of a task title and applicable sharing record at a listed revision | No grant |
| 分享视图、上传状态 | `SharingView`, `UploadState` | The policy at this revision, observed counters and the reason for sending or waiting | No guarantee of drain |
| 分享记录 | `SharingRecord` | The original instruction plus any proven first stop under that instruction | Linked to a receipt and a seal |
| 分享达标 | `SharingEnd` | First proven sufficient condition or conjunction under one explicit policy | Later received bytes cannot undo this observation |
| 分享计量 | `SharingTotals` | Confirmed bytes and active time with their uncertainty, excluding private writer identity | A missing observation cannot show a ratio |
| 分享资格评估 | `SharingAssessment` | Verdict from one completeness, sample and goal | Not an upload grant |
| 上传请求 | `Upload` | A peer asks for one block of a verified piece | Separate from local playback budgets |

## Missing selected files

| Chinese | Code | Meaning | Not |
|---|---|---|---|
| 补建缺失文件 | `ReplacementStore`, `ReplaceMissing`, `replace_missing` | Exclusively create a new object for a missing selected member after an explicit recheck and proof of writer absence | Never adopts an existing file |
| 补建租约 | `ReplacementLease`, `Replacement`, `prepare_replacement` | Exclusive custody of the old mapping and the pinned result through the replacement commit | Cannot grant transfer |
| 实物标记 | `SavedFile::identity` | Random token of the current stamped visible file | Separate from the immutable payload claim |
| 待补建文件组 | `ReplacementFiles`, `replacement_files` | Current named choice, base and reserved spellings eligible for exclusive inspection | No permission to transfer |
| 主动复检 | `Recheck`, `recheck_requested` | Durable request for a fresh check of the current files, including replacement of missing members after exclusive handoff | Never a resume or a change of selection |
| 直接复检 | `recheck_direct`, `finish_recheck`, `Report::Checking` | Read every selected piece of a finished task afresh under shared custody | A valid seal is only the starting point |
| 原父目录标记 | `SavedFile::parent` | The root token or the random token of the original stamped leaf directory | Another stamped sibling cannot take its place |
