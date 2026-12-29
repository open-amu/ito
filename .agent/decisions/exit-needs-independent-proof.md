# Exit needs independent proof

**Decision.** Replacing or releasing an unsettled writer or create requires three proofs together.
1. the host's independent survey of this exact old session, including calls, children and handles,
2. an unused successor registration on the same driver instance with a higher epoch, and
3. exclusive custody of the entire file group in one lease.

Bind an unanswered create to the exact `Uncertain` attempt. Store the witness alongside the
open question. Never infer a reply, binding, rejection or stop page. Isolate late answers.

**Why.** A parent can reap its child. A self-restarting host needs equivalent [platform evidence](../evidence/platforms.md).
**Rejected.** A free lock, absent PID, PID lacking birth and boot identity or `DriverNotBuilt`
could leave a late create or surviving child writing the same files.

**In-process drivers, 2026-12-29.** On [tested platforms](../evidence/capabilities.md#process-lifetime-lock),
the [process lifetime lock](../../adapters/ito-sqlite/src/process_lock.rs) and its record can supply
item 1. Closing the store releases only `.ito-lock`. A forced unmount can take `.ito-life` away from
a living owner. An inherited descriptor can also keep the lock after the owner dies.

**What the proof assumes**

1. Only Ito changes the contents of the database and `.ito-life`. Putting back old contents of either
   or both files, or opening a copy of the volume, is a restore and must go through [`restore`](../rules/behaviour.md#restart).
2. Data that was synced stays on disk.
3. The system reports boot, process and volume identities correctly.

**Owner.** Take the lock and inspect its record before changing the database. Compare boot session,
PID and process start time. On macOS use `KERN_PROC_PID` for both processes so a new owner of
the PID can be identified even when it belongs to another user. A living owner, including the
caller, means `Busy`. Leave the record untouched. A released record or a confirmed exit allows
the next check. An inconclusive observation excludes all previous executions.

**Linux containers.** Within one boot the PID namespace must match. Start ticks are comparable
across time namespaces when both observers have the same `boottime` offset. A different or
unreadable offset gives `Unknown`. The offset reported for children is usable only when they
share the observer's time namespace.

Restarting a container can change its PID namespace. The new host cannot determine whether the
previous owner exited. Opening then ends prior coverage and can permanently block an unsealed
task. Further opens cannot recover that evidence. A supervisor restarting only the host inside
the same container preserves the PID namespace. Deployments already using `--pid=host` share the
host PID namespace. Both still require comparable clocks and an observable process.

**Files.** Match the storage history, volume UUID, Btrfs subvolume, both inodes and a shared random
mark. An inode can be reused. The device number can change on remount, so compare it only between
the pinned parent directory and both files at open. An unavailable stable identity ends coverage.
Other I/O errors fail the open. Before issuing proof, recheck both names and the record and require
an independent open of the lock file to conflict.

**Coverage.** Start after the highest existing execution ID on upgrade or a break in coverage.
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
