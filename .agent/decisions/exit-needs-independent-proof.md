# Exit needs independent proof

**Decision.** A task whose writer or create call was never settled gives up its files, or gets a
successor, only with three proofs at once:

1. the host's own survey says that this exact old session has exited, including its calls, children and
   handles;
2. a successor registration on the same driver instance, with a higher epoch, exists and is unused;
3. this process holds the whole file group exclusively, in one custody lease.

For an unanswered create the proof is bound to that exact attempt in state `Uncertain`.

**Why.** A free lock, a dead PID or a missing driver can each be true while a late create still runs or a child
still holds a handle. Releasing then lets two writers into the same files.

**What it does not do.** An exit witness never invents a reply, a stop page, a binding or a rejection. It is
stored next to the open question. A late answer is still isolated.

**Not enough on its own.** A free lock, a process ID that no longer exists, a PID without start time and boot
identity, or `DriverNotBuilt`.

**Exception, decided on 2026-12-27.** If the driver runs inside the host process, a lock held for
the whole life of that process may stand in for the survey in point 1. Points 2 and 3 still apply. The lock has
its own file, is taken before any backend registers and stays held when the store closes. Only the kernel
releases it at process end, or Ito after a clean close that took back every backend. It never attests a session
of the same process, one no newer than its lock file, one from a restored backup, or a driver in another process.
A platform may rely on it only after [forced-kill tests](../evidence/capabilities.md#process-lifetime-lock).
The [process lock](../../adapters/ito-sqlite/src/process_lock.rs) uses `.ito-life`. A matching record
binds its lower bound to the same storage history, database and physical sidecar. An ordinary
host open discards that record. The next owner starts coverage after the highest existing
execution ID. Closing the store releases only `.ito-lock`.

A clean handoff keeps the valid lower bound only when the [final writer transaction](../../adapters/ito-sqlite/src/shutdown/proofs.rs)
rules out unsettled creates, finds zero active managed bindings and every registration has
returned. An unsent successor can then dispatch on the next open and remain covered if its
host dies before the first checkpoint. An already drained binding cannot qualify even while
its claim awaits release. If shutdown certified any retained binding, the lock record is
discarded so the next owner cannot infer that this process died.

Failed startup may return the unspent reservation after closing the store if no session ever
registered. It preserves the earlier record. Returning a registered session cannot undo its
registration. Losing the physical record during operation stops the host without certification.

If either birth time is unsupported or falls at or before the Unix epoch at open, keep the
lock and clear its old coverage. A reused inode cannot establish continuity. Losing identity evidence
mid-session or failing another metadata operation is still an error.

**Limits.** Only hosts with such a survey can use it. A parent process that reaps its child qualifies. An app
that restarts itself has to show one per platform first, see [platforms](../evidence/platforms.md).

**Open again when** a platform offers a stronger exit guarantee that covers in-flight calls.

Code: [checkpoint/exit.rs](../../crates/ito-ports/src/checkpoint/exit.rs),
[checkpoint/settlement.rs](../../crates/ito-ports/src/checkpoint/settlement.rs),
[adapters exit.rs](../../adapters/ito-sqlite/src/checkpoint/exit.rs). Merged as `2b0dd8f` and `ffec0d0`.
Tests: [offline.rs](../../tests/faults/offline.rs), [successor after a handoff](../../tests/faults/managed/process_lock/successor.rs),
[excluded executions](../../tests/faults/managed/process_lock/handoff.rs).

**Retiring one writer.** When there is no usable checkpoint, a missing reply cannot justify
a new create. [Retirements](../../crates/ito-runtime/src/checkpoint/retirement.rs) first proves
either an orderly close or the three conditions above. Under the drain lease a single transaction
moves the whole claim to an unsent successor. This frees a session without freeing any file.
Dispatch still requires its own grant, readback and a scan of the entire inherited choice.
A removed task follows the stop and release path instead.

**Interrupted scan.** Only the original live driver can close in place. Pause, audit and flush its
selected files even if the scan cannot finish. A partial bitmap would omit unchecked pieces and
cannot serve as a seal. Transfer the claim without that bitmap and require a full scan next time.
Requiring process death instead would strand a normal quit on hosts without an exit survey.
