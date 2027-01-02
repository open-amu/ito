# Recover after output space runs out

**Decision.** Preserve [OutputFull](../rules/terms/core.md) on write, early
writeback or sync. Keep the original pins. Stop receiving and report DiskFull.
Inhibit the route even if the observation came from a checkpoint.

| Evidence | Permitted action |
|---|---|
| Failed ordinary disk ticket or direct checkpoint flush | Latch the cause across turns. A command or close can start retirement |
| Pending sync of an issued pause or recheck | Repeat only that sync. Wait for inspection of the same action |
| Full sync before changing the picker | Keep both groups for a new sync with backoff. No priority mutation has occurred |
| Partial write while verifying an installed selection | Leave the choice unanswered. Only an independent removal can collect stop evidence |
| Final checkpoint flush out of space | Withhold the sample. Require separate unsealed retirement |
| Space still unavailable during retirement | Keep the group and retry the sync with backoff |
| Unknown sync, lost reply or failed join | Withhold closure. A missing writer after uncertain creation requires exit proof |

An unsealed handoff still requires a confirmed join, fresh sync, closure
of the original handles and exclusive custody. Carry forward the choice
and user intent. Verify the entire selection before trusting any pieces.
Removal uses its own stop. Pending commands still require inspection.

**Why.** A partial write can precede a space error and a delayed flush can
reveal it. A successful path audit gives no information about capacity.
The database's Full outcome proves transaction rollback only.

**Rejected.** Repeating a payload write assumes no bytes changed. Losing
the registration can strand a healthy set of handles until process exit.
Restarting on every audit can loop while the disk remains full.

[Managed resume](host-task-id.md) can now signal the original worker once
without a new run command. Never clear an unanswered action or replay the
write. The same retirement checks and backoff still apply.

**Open again when** a platform can reliably signal available space. Keep the
[disk tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary.rs)
and [transfer decisions](../../crates/ito-profile/src/session/transfer/tests.rs).
