# Exit needs independent proof

**Decision.** Replacing or releasing an unsettled writer or create requires three proofs together.
1. the host's independent survey of this exact old session, including calls, children and handles,
2. an unused successor registration on the same driver instance with a higher epoch, and
3. exclusive custody of the entire file group in one lease.

Bind an unanswered create to the exact `Uncertain` attempt. Store the witness alongside the
open question. Never infer a reply, binding, rejection or stop page. Isolate late answers.

**Why.** A parent can reap its child. A self-restarting host needs equivalent [platform evidence](../evidence/platforms.md).
**Rejected.** A free lock, a PID lookup alone or `DriverNotBuilt` cannot account for a late
create or surviving child writing the same files.

**In-process drivers, 2026-12-29.** On [tested platforms](../evidence/capabilities.md#process-lifetime-lock),
the [process lifetime lock](../../adapters/ito-sqlite/src/process_lock.rs) and its record can supply
item 1. Closing the store releases only `.ito-lock`. A forced unmount can take `.ito-life` away from
a living owner. On Unix an inherited descriptor can also keep the lock after the owner dies.

**Concurrent child startup.** On Unix explicitly unlock the host registration and
unused lifetime reservations in the acquiring process. An active lifetime reservation
requires a successful release before the last check drops it. Preserve the lock
until process exit on abandonment. Involuntary loss closes only one reference.
Close-on-exec alone leaves a [reproducible interval](../evidence/linux-exit-proof.md#concurrent-child-startup)
where the child delays even an ordinary open after a confirmed handoff. Unlocking
directly at the release write could let another owner race remaining checks.
File-group leases still require the last close. A Unix child can inherit a
directory description before exec. While it lives a conflicting open must
return `Busy`. Explicit unlock would also release the child's protection.
[Isolate fixture launches](../evidence/linux-exit-proof.md#file-group-handoff)
when a test requires exclusive control of the last close.

**What the proof assumes**

1. Only Ito changes the contents of the database and `.ito-life`. Putting back old contents of either
   or both files, or opening a copy of the volume, is a restore and must go through [`restore`](../rules/behaviour.md#restart).
2. Data that was synced stays on disk.
3. The system reports process and volume identities and any platform-specific boot identity correctly.
4. On every platform a local volume is attached to one computer at a time. When the volume
   leaves, all old handles on that computer permanently lose write access, including after
   reattachment. Mounting the same disk on multiple computers at once is unsupported.
   After a move the new host may decide exit by its local process observation.

**Owner.** Take the lock and inspect its record before changing the database. Compare the
local PID and start time. On Unix also compare the boot session. On macOS use `KERN_PROC_PID`
for both processes so a new owner of the PID can be identified even when it belongs to another
user. A living owner, including the caller, means `Busy`. Leave the record untouched.
A released record or a confirmed exit allows the next check. An inconclusive observation
ends persistent coverage unless the Linux check below succeeds. A [managed review](recovery-reviews.md)
can obtain a new independent observation for one earlier obligation during this opening.
No later opening may infer exit from a review.

**Windows.** Use [one process handle](../../adapters/ito-process-sys/src/windows.rs) for creation
time and a zero-time wait. Matching creation time and an unsignalled process mean `Busy`.
An unassigned nonzero PID, a signalled object or a different creation time establishes exit.
A retained handle can outlive the process, including one that exited with code 259. A missing
right, incomplete identity or other error gives `Unknown` and ends prior coverage. An inaccessible
system process reusing the number can therefore strand an unsealed task indefinitely.
There is no disk fallback. Do not infer exit from boot changes across hibernation or fast startup.
No machine identifier, boot identifier or sequence number is recorded.

**Linux containers.** Within one boot, looking up a PID requires the same PID namespace. Start ticks are comparable
across time namespaces when both observers have the same `boottime` offset. A different or
unreadable offset gives `Unknown`. The offset reported for children is usable only when they
share the observer's time namespace.

After a container restart the new namespace can hide the owner. A registered in-process writer
retains the open file description until handoff or exit. This argument requires the lock to keep
excluding a second opener across lazy unmount and remount of the same attached filesystem.
The [Linux harness](../../tools/ci/remount.sh) checks that condition on local XFS, ext4 and Btrfs.
Detaching the disk can break that connection. The filesystem UUID survives a detach and a device number
can be reused. Check [the kernel's disk sequence](https://docs.kernel.org/admin-guide/abi-stable.html)
as well. It belongs to the whole disk, so distinguish partitions by their device numbers.

Only for `Unknown` with a complete owner from this boot may the acquired lock and an identical
[disk identity](../../adapters/ito-sqlite/src/process_lock/file/record/linux.rs) stand in for the
process observation. Require a complete set at both opens, including every Btrfs member. A missing
sequence, unreadable sysfs, inconsistent device count or any difference ends prior coverage.
A later open cannot restore it. A task killed before its first seal may then remain blocked.
A visible live owner still means `Busy`. A confirmed exit needs no disk match, even after a remount.
Keep all file and custody checks in either case. See [Linux checks](../evidence/linux-exit-proof.md).

**Files.** Match storage history and the shared random mark. On Unix match volume UUID,
Btrfs subvolume and both inodes. An inode can be reused. Compare the pinned directory's device number with both files at open.
This mount check is separate from the Linux disk set. An unavailable stable identity ends coverage.
Other I/O errors fail the open. Before issuing proof, recheck both names and the record and require
an independent open of the lock file to conflict.

On [Windows NTFS](../evidence/windows-exit-proof.md) require the same full volume serial for the
directory, database and lock. Bind both 128-bit file IDs. Read and overwrite the locked range
only through its locking handle. Flush the file and then the directory on publication and release.
Reopen through the checked directory walk for the conflict test. A surviving child can keep
a handle after Windows drops the lock, so [check inheritance](../../tests/platform/windows/locks/inheritance.rs)
independently of exclusion.

**Coverage.** Linux lock format v3 adds a checksum-covered digest of the ordered device and sequence
pairs. Fixed size keeps in-place publication possible as membership changes. A zero digest means
unavailable. Older records grant no proof. This lock change needed no migration beyond v16. macOS keeps lock format v2.
[Windows v1](../../adapters/ito-sqlite/src/process_lock/file/record/windows.rs) has 100 bytes.
The 56-byte common prefix holds the floor, random mark and binding. Append a 32-bit PID and
64-bit creation FILETIME, both big-endian. Zero both on release. SHA-256 covers the domain
`ito-process-lock-windows-v1` followed by these 68 bytes. Append the 32-byte digest.
Start after the highest existing execution ID on upgrade or a break in coverage.
Commit the new database mark first. Overwrite a full-sized record in place to keep its evidence
until the first write. Sync the record and parent directory before registration.
A torn record or a mismatch loses coverage. An ordinary open or restore clears it.
Exclude this owner's registrations, external drivers, already drained bindings and executions
at or below the lower bound. After store close, a failed startup may record release only if
no session ever registered.

Preserve coverage for an unsent successor across clean handoff only when every registration returned
and the [final transaction](../../adapters/ito-sqlite/src/shutdown/proofs.rs) excludes unsettled creates
and active bindings. A retained binding clears the database mark in that transaction, before the
owner records release. This order protects a crash between the two writes.

**Rollback on Windows.** Drain and close every registered writer and close the profile before
returning to an older Windows build. The older build cannot check this owner and can clear
the record and database mark. It cannot recover interrupted work via this proof. Upgrading
again cannot restore lost coverage. Leave the database and sidecar together.

**Closing during native startup.** A slot can be full or a worker can
fail before dispatch. Close can begin after the session thread exits
and before the coordinator joins it. Preserve the [returned reservation](../map/profile.md)
in that thread's result only after the process registration retires.
Checking the close flag inside the thread would miss this ordering.
Treating every native failure as a returned reservation could hide a
failed join after dispatch. Still require the usual checks on prior
executions and the final transaction.

**Edits before registration.** An earlier admission scan can still
start a [session](../map/profile.md) after removal or a change of choice.
Check again before choosing an epoch. Return the slot on release or
removal without a writer. A checkpoint from a bound writer cannot authorize
restart after removal or with an unconfirmed choice. Retrying the same
plan would hold a slot indefinitely. Keep the independent settlement
path when proof exists. Otherwise return the slot so the coordinator
can drain a confirmed stop on removal or report the missing proof.

**Live retirement.** The [original driver](../map/checkpoint-and-restart.md#retire-one-writer) can prove
closure directly. Flush the installed picker, discard partial scans and require separate proof
after a failed payload audit. Keep all claims on an unsent successor in one transaction under
exclusive custody. Dispatch still requires a grant, readback and a full scan. Removal requires release.

**Open again when** a platform offers a stronger exit guarantee covering in-flight calls.

[Witness](../../crates/ito-ports/src/checkpoint/exit.rs), [settlement](../../crates/ito-ports/src/checkpoint/settlement.rs),
[store](../../adapters/ito-sqlite/src/checkpoint/exit.rs) (`2b0dd8f`, `ffec0d0`).
[Kill](../../tests/faults/offline.rs), [successor](../../tests/faults/managed/process_lock/successor.rs), [exclusions](../../tests/faults/managed/process_lock/handoff.rs).
