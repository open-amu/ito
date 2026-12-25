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

**Limits.** Only hosts with such a survey can use it. A parent process that reaps its child qualifies. An app
that restarts itself has to show one per platform first, see [platforms](../evidence/platforms.md).

**Open again when** a platform offers a stronger exit guarantee that covers in-flight calls.

Code: [checkpoint/exit.rs](../../crates/ito-ports/src/checkpoint/exit.rs),
[checkpoint/settlement.rs](../../crates/ito-ports/src/checkpoint/settlement.rs),
[adapters exit.rs](../../adapters/ito-sqlite/src/checkpoint/exit.rs). Merged as `2b0dd8f` and `ffec0d0`.
Tests: [offline.rs](../../tests/faults/offline.rs).
