# External behaviour

This page defines host guarantees. See the [map](../map/overview.md) and [decisions](../decisions/README.md).

## Invariants

| ID | Always true | A violation looks like |
|---|---|---|
| I1 | One application task ID or internal request ID accepts at most one intent per profile and principal | A retry creates a second task, or changed input under the same ID is swallowed |
| I2 | A managed output has at most one execution generation that may write | A new writer gets a directory while the old one has not stopped |
| I3 | A late result is evidence. It never overrides a newer user intent | A removed task shows as running again |
| I4 | Every confirmed key change can be found again in the log or in a consistent snapshot | A client loses a completion, failure or removal after a disconnect |
| I5 | Readable, selection complete, everything verified and uploading are separate facts with separate evidence | A player reads zeros from a preallocated file, or a finished selection is shown as a full seed |
| I6 | Resources are bounded. A slow driver or client cannot exhaust the control path | A bulk import makes it impossible to stop a task |

## Contracts

### Requests

- Only explicit creation mints a profile. Discovery refuses missing data and a mismatched expected owner.
  Restore preserves the displaced database and advances past both known storage epochs. Preserve unsent sessions and advance the same instance after dispatch.
- A receipt confirms committed acceptance only. A timeout or missing receipt gives no proof about an external action.
- A managed call retries only definite refusals within one budget. After admission a streaming export budgets each verified read and store operation separately. Exhaustion returns `Busy` without acceptance. Report an [action](../decisions/host-feedback.md) that distinguishes refusal from an uncertain result.
- For an unknown outcome look up the receipt or replay the identical request and window. Shutdown cannot turn it into a refusal.
- Authorization is checked on every access, before replay. Only the host supplies the caller. Task quotas count claims through release and never grant access.
- [Add](../decisions/host-task-id.md) commits the key, first intent including uploads, chosen root, metainfo, sources, names, pinned choice and receipt together. Match the original even after release or restore.
- [Task settings](../decisions/task-management.md) replay the original operand and any tracker attachment, including an explicit clear. Never reapply a move or a positional edit against later state.
- Accept the [default qBittorrent range](../decisions/import-limits.md) without size or shape refusals. Retain original info bytes, refuse duplicate keys, hide links and ignore addresses inside info. Creation checks original info-hashes, both for hybrids, or recorded absence for independent hosts. A later supply leaves that request intact.

### External actions

- Commit call rights before the driver call and results separately afterwards. Never hold a transaction or global lock across the call.
- After a lost reply allow only read-only inspection until proof arrives. Missing records, expired heartbeats and disconnections prove nothing.
- "Accepted", "in effect" and "stopped writing" are reported separately.
- A task never moves to another backend on its own.

### Files

- Writing requires an authorized root, exclusive ownership across processes, a claim on every output, the current generation and a driver confined to the output. If one is unknown, no new writer is admitted.
- Register every claimed root before consuming recovery evidence. Resolve existing tasks by their manifest root even if the default changes.
- Names from torrents, servers and backends are untrusted input. Only cleaned names may be displayed or used as components.
- Before dispatch or restart, the registered content must match the task, including absence. Refusal consumes no writer attempt. Release erases the stored envelope and file names while retaining the identity and title.
- A verified metainfo layout can reserve a choice before dispatch. Keep it pending through restart until priority readback.
- A paused unfrozen writer can accept and verify priorities without resuming. Removal takes precedence. Allow authorized replacement while paused before dispatch. After dispatch wait for the pending result.
- A file preference cannot change membership, completion or playback deadlines. Accepting a new selection clears the preference even if application later fails.
- Never overwrite files. [Export](../map/export-and-delete.md) needs a verified member, one durable rename grant and independent readback. Ordinary removal keeps payloads. Require separate owner consent for the version and all allocations, including deselected files, before deleting payloads. Clean only recognized members under exclusive custody after release. Only an [explicit check](../decisions/requested-recheck.md) permits replacing missing selected files under exclusive custody after writer closure.
- Create visible files exclusively under the pinned root, separate from internal files. Managed open refuses old layouts.
  A rename requires the original stamped parent, file and native identity. Keep the directory guard and original names across eviction. [Reopen](../decisions/file-reopen.md) only after checking identity, stamp and link count. Sync dirty handles before eviction and retain them on failure.
- Keep a named choice refused before a send visible without a fallback. After return and retirement only a fresh
  first dispatch can inherit it under full recheck. Never reopen a rejected version or override a newer choice.
- Release requires every writer stopped, every reader closed and all handles gone. Timeouts, free locks and dead
  process IDs never prove this. Only in-process drivers on [qualified platforms](../evidence/capabilities.md#process-lifetime-lock)
  can use the [process-lifetime proof](../decisions/exit-needs-independent-proof.md).

### Restart

- Opening starts no transfer. Resolve open questions first. Reconfirm managed network settings and conditions on every open. Missing exit proof can block network expansion and clean shutdown.
- Use durable requests and receipts for managed commands. Blockers are transient. Check an explicit version before any no-op. Coalesce equal intent, files, settings and pending checks. Pause cancels a requested check even while paused. A running retry can lift only its own local suspension.
- Admit ordinary waiters in creation commit order as amended by authorized moves. Recheck the order before admission. A move never displaces a writer, outranks playback or resets a delay.
- A managed list starts or rebuilds at one position. Each pull confirms the prior update. Live observations cannot precede replay of their revision.
- A concurrent pull or read on the same managed handle returns `Busy`. Shutdown takes precedence, rejects calls, wakes waiters with `Closed` and stops announcements.
- `cancel` is repeatable, returns immediately and wakes callers waiting for events or playback replies. A queued or running database read must finish, even on a stalled disk.
  An interrupted pull or read returns `Cancelled` without a list update, cursor change or buffer change. A buffer copy already started finishes normally. Cancelling an export after issue can leave `OutcomeUnknown`.
- Backups use a dedicated connection in turn. Shutdown callers share one result. Each deadline covers both readers. Timeout retains ownership for retry. Drop cannot certify shutdown.
- The same driver resumes with a new session epoch, and only after the old writer is proven to have stopped.
- Retirement requires a verified close or independent exit, plus exclusive custody. Transfer the full claim to an unsent execution. Preserve the user's latest effective choice.
  Every replacement writer verifies the priorities and rechecks all selected pieces. Retirement never releases files or grants a create.
  During a recheck, a managed profile can retire its own paused writer after flushing and verifying closure. Discard the partial scan. Never save it as a checkpoint or require a separate process exit.
  Flush the installed picker before carrying unsent choices or pauses. Never infer a user pause.
  Grants need a result or independent exit. Wait for the root. Missing or changed paths and an interrupted
  disk worker require [unsealed retirement](../decisions/retire-changed-paths.md), without a shutdown receipt.
- Only pieces verified by the new session count as present. A task with registered metainfo hashes its whole selection after every restart.
  Without it, the same driver format and an unchanged choice, hash every saved piece inside the selection.
  A changed format or a replacement choice before the successor's first seal requires hashing the whole selection.
- A task predating metainfo storage requires a one-time supply matching its confirmed layout. After supply, recheck the whole selection even with the same driver format.
  If it contains data and no selected piece verifies, keep the writer paused and the files claimed. The host must report the failure to the user.
- Commit bounded checkpoints, counters, serial, selection progress and event together. Seal fresh completion promptly. Publish any external checkpoint durably before referencing it.
- Restore rotates the store epoch and invalidates old grants and requests. [Confirmation](../decisions/recovery-reviews.md) requires independent proof of exit or a complete restore inventory at the same watermark.
- Leaving the program never changes the user's long-term intent.

### Playback

- Count only verified intersections for individual files. Deliver only verified, readable ranges. Never fill holes with zeros or expose bytes of neighbouring files.
- Successful copies renew the lease. After 30 idle seconds release the guard. A managed read needs a fresh grant under the same intent.
- With a writer, require a successful `read_piece_alert` or a fenced read in the same disk queue with possession checked at both ends. During restart recheck, prioritize the requested file. Only its verified pieces may be read before the full seal.
- Without a writer, require an unsent successor, sealed coverage of every piece of the requested file, a live grant and shared custody excluding writes and drain. Pause never enables transfer. Hand off queued playback when a writer starts.
- Only pending playback for a selected file may displace a progressing download. Protect incomplete readers and outstanding grants. Recheck both intents before retirement.
- Verify whole pieces before caching or cutting. Verify reread blocks against those digests and recheck authority and source at delivery. Absent pieces are not damage.
- Revoke inherited completion and emit its event atomically on verified damage. Path failures alone never revoke it. Repair needs released pins and run intent.
- Seeking ends the old window. Late data never wakes a reader of the old window.
- Cancelling one reader withdraws only its demand. Other readers, download and sharing continue.

### Sharing

- Uploading starts off. Managed uploads require an explicit [policy](../decisions/managed-uploads.md), a confirmed route and a fresh grant while downloading. The separate seed slot can neither download nor register as a writer.
- Divide by actual downloaded bytes, never selection size. An unresolved counter gap blocks ratio-based uploading and success.
- Count only proven active time. Exclude pause, sleep and crash intervals. A managed goal met on a seal stays met until a different policy is accepted.

### Network and secrets

- Network capabilities default to off. Reject unsupported managed settings in full. Reading saved settings never confirms them. Intersect build, driver, source, host and user policy. Never use system DNS through a proxy or count its failure as a private site failure.
- [Desktop connections](../decisions/session-connections.md) default to 100 per task and 500 total. Refuse more than 200 per task. Reserve process handles on open, report reductions and withdraw historical grants before reissue. Keep disk work bounded independently of the connection grant. A deferred receive cannot lose bytes, replay a message or revive a stopped peer.
- Treat an omitted payload rate as unlimited only in its own direction on an authorized route. Reject explicit zero. Preserve finite profile and task ceilings through storage, withdrawal and native readback. Managed network shares follow eligible sessions. Version each new divisor. A task can only reduce its share. Require all withdrawals and readbacks before expansion. Retain a route across edits only with [continuous proof](../decisions/task-management.md#transport-and-the-picker).
- [Replace a listener](../decisions/listener-replacement.md) only on a final verified closure. A duplicate cannot choose a different endpoint. Keep [ports](../decisions/managed-listening.md) through driver join. Publish only the matching readback. Limit managed [NAT-PMP](../decisions/managed-listening.md) to one observed same-link gateway. After a lease request require confirmed deletion before reuse.
- A private torrent uses one of its own HTTPS trackers at a time. Only failure permits a switch. Disconnect peers and discard queued candidates before contacting the replacement.
- Use v1 for discovery when present, otherwise the first 20 bytes of v2. Only public writers may share DHT. Advertise only a verified listener on the same global IP. Return each lookup and port grant on withdrawal and reject late replies. Keep grant evidence separate from service health.
- A public writer may retain up to 200 distinct public candidates in batches of at most 128 in memory. Discard them when the proxy changes. Recheck the [origin and address](../map/driver.md) under the new grant. Without a listener, IPv6 needs direct TCP and grants no inbound socket.
- A working source wins. Report `Discovery::Waiting` during bootstrap or a prior minimum interval, and `Discovery::Failed` only on definite failure with no usable source.
- Policy exclusions, deferrals, local contention and stale work supply no tracker result. Keep unverified protocols hidden even when another source works.
- Refuse private tracker edits. Preserve the site's minimum interval across public edits on the same writer. Authenticate the full batch before exposing domains. Keep authorized live peer samples out of events, storage and subscriptions.
- Publish a fresh encryption slot only after confirmed insertion. Never recreate a lost replay key or replace existing slots. Errors and logs carry no paths, addresses, tracker URLs or keys.

## Scenario numbers

Tests and benchmarks name the scenario they cover. "None" means that no test may claim it yet.

| ID | Scenario | Where |
|---|---|---|
| T01 | Replay: same key with same or changed input, old window, old epoch | `tests/contracts/{acceptance,authority}.rs` |
| T02 | Atomicity: event insert fails, disk full at commit, reply lost after commit | `tests/faults/{atomicity,lost_reply}.rs`, disk full in `adapters/ito-sqlite/src/commit/tests/` |
| T03 | Create against remove, before and after dispatch, and a wrong stop notice | `tests/faults/restart.rs` |
| T04 | Notifications out of order: old session, old generation, duplicates, reused native IDs | `tests/contracts/delivery/notifications.rs` |
| T05 | Paths and processes: aliases, swapped links, competing profiles, surviving writer, inherited locks | `tests/faults/managed.rs`, `tests/platform/`, `adapters/ito-sqlite/src/process_lock/file/tests/reopen/handoff.rs` |
| T06 | Publishing a file, resuming HTTP, cleaning released files, killed around rename and erase | [Export and deletion kills](../evidence/export-and-delete.md). HTTP untested |
| T07 | Restored backup. Switching drivers or machines | `tests/contracts/restore.rs`, the switch: none |
| T08 | Views: concurrent update, lost wakeup, repeated event, narrowed permission, kill | `tests/contracts/watch.rs`, `tests/faults/profile/subscription.rs`, `tests/contracts/libtorrent/profile/reader.rs` |
| T09 | Pieces and sharing: failed selection, boundary piece, two readers, seek, counter reset | `tests/contracts/selection/`, `tests/contracts/libtorrent_peer/` |
| T10 | Overload: full queues, slow subscriber, stuck instance | `tests/contracts/limits.rs`, `crates/ito-profile/src/coordinator/tests.rs` |
| T11 | Lifecycle: kill, clean exit, repeated loading, ABI mismatch | `tests/faults/shutdown.rs`, `tests/faults/profile.rs`, `native/ito-lt-sys/tests/` |
| T12 | Security: malformed frames, foreign principal, hostile source, leaked secrets, blocked egress | Principals, sources and egress in `tests/contracts/`, frames: none |
| T13 | Driver combinations in a build | None |
| T14 | Choosing SDK artifacts | None |
| T15 | Packaging and loading in a host | None |

| ID | Benchmark | Passes when |
|---|---|---|
| B01 | Steady throughput against the bare driver | At least 95% of the bare driver |
| B02 | Control latency with 10,000 records, 100 active tasks, 100 commands per second, 10 minutes | Accepted p99 at most 100 ms, refusals and timeouts below 0.1% |
| B03 | Subscriber paused for 60 seconds, also with a pruned log | Budget kept, no gap in key changes, a rebuilt view matches the store |
| B04 | First range, seek, two readers, repeated cancel | No wrong byte, no stale wakeup, p95 at most 10% above the reference |
| B05 | Sharing 100 and 1,000 records for 24 hours, 72 for release. Count loaded and parked separately, cycle playback and subscriptions | Leases, subscriptions, handles and memory return to baseline. Report idle CPU, uploads, recovery time and rechecked bytes |
| B06 | One driver blocked, slow disk, full disk, disconnects | No confirmed command lost, healthy instances stay controllable |
| B07 | 1, 2 and 4 machines | Single ownership and no double writer before any efficiency number |

A target is never met by switching off verification or durability. Results so far are in
[evidence](../evidence/capabilities.md).

## Changing behaviour

Change this page with the code. Document any weaker promise, reason and replacement in [decisions](../decisions/README.md). IDs are never reused.
