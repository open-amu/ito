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

**In-process exception, 2026-12-27.** On [tested platforms](../evidence/capabilities.md#process-lifetime-lock),
the [process lock](../../adapters/ito-sqlite/src/process_lock.rs) can supply item 1 alone. Take
`.ito-life` before any registration. Closing the store releases only `.ito-lock`. Keep the lifetime
lock until process exit or clean handoff. A failed startup can return its unused reservation after
store close and preserve the old record only if no session ever registered.

The lower bound belongs to this storage history, physical database and physical sidecar. Exclude
this process, external drivers, restores, already drained bindings and executions at or below the bound.
An ordinary open clears coverage. Start again after the highest existing execution ID. At open,
if either birth time is unsupported or at or before the Unix epoch, clear coverage but keep the lock.
An inode can be reused. Other metadata errors or a lost identity during operation prevent certification.

Preserve coverage for an unsent successor across clean handoff only when every registration returned
and the [final transaction](../../adapters/ito-sqlite/src/shutdown/proofs.rs) excludes unsettled creates
and active bindings. A retained binding certified by shutdown invalidates coverage.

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
