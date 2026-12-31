# Keep the shared seeding session off

**Decision.** Leave the [reserved native place](session-slots.md) unused
in the product. Keep the [probe](../../native/ito-lt-sys/probe/seeding) in
the experiment build only. Do not transfer a completed writer's files
or totals on this evidence. Keep ordinary restart verification,
ratio gap handling and the writer's egress checks intact.

**Why.** In the [paired experiment](../evidence/read-only-seeding.md),
playback and isolation passed. Download speed remained undecided.
The lower end of the paired interval fell below the minimum. Aggregate
speed alone would have obscured this. The work also increased CPU
time per GiB downloaded.

**Rejected.** Repeating a pair for its speed would bias the comparison.
Using a download slot would reintroduce contention for a writer.
The library's seed mode can remember verification after the first
read. It cannot detect a later edit before every handoff.

**Scope.** The independent host keeps its existing per-writer sharing
contract. Managed upload while downloading can be evaluated independently.
Do not offer an application a completed seeding policy that cannot run.

**Reopen when** the maintainer chooses a revised design. Measure that
design under the same gates, then establish the managed file handoff,
accounting, cancellation and recovery contracts before enabling it.
Private routing, large file sets and long runs need their own evidence.
