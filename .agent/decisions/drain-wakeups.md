# Waking a retiring writer

**Decision.** Keep the single file drain workspace in the scheduler ledger. Returning
it signals the existing drain condition. Only a live retirement refused that workspace
can shorten its backoff. Wait after dropping all runtime reservations. The session
keeps its edit and the original closing evidence. Recheck abandonment and acquire
again. A wake grants no claim, send right or place in line.

**Why.** Eight closing sessions can otherwise retry in step even when the workspace
is already free. Checking availability under the same mutex used to arm the wait
also covers a return before the caller gets to sleep. A bounded wait still lets a
worker notice abandonment if another owner is stuck. A caller timeout is independent.

A preflight execution number is only a candidate. Refresh it after acquiring the
final workspace even when the seal did not advance this task. A different task
can consume a number during closure. SQLite still checks the number in the transaction.

**Rejected.** Random Windows delays only spread the collisions. A second queue
would need cancellation and could compete with urgent removals. Waking for every
busy operation would let a retirement's own root check shorten a real file or driver
retry. Do not keep the workspace while pausing or flushing.

**Open again when** more than one file workspace fits the stated resource budget,
or the [concurrent close checks](../evidence/drain-wakeups.md) show starvation.
