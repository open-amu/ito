# Remember an upload goal across writers

A user can choose a policy before any writer exists. Use an ordinary
[command](../map/commands.md) to record this intent. Only a writer can
obtain a separate, short-lived [send grant](../map/sharing.md). The
[shared seeding experiment](read-only-seeding.md) left completed tasks
out of scope. Reject both policies that would allow them.

## Which policy applies

- The initial choice belongs to the original add. Bind its canonical 35 bytes
  to the existing digest. A retry compares them even after another choice,
  removal, release or activation of a backup.
- For a changed policy keep the existing request window, task version and
  fixed-size receipt fingerprint. Validate the exact policy linked to that
  operation on both replay paths. A different operand conflicts.
- [Script 048](../../adapters/ito-sqlite/migrations/048_sharing_intents.sql)
  in v17 records non-default additions and all subsequent changes. The
  latest command at the displayed control version applies. An explicit
  disabled command shadows any independent setting. Absent commands leave
  the independent host's existing contract intact.
- A retained change carries a 32-byte digest of its public projection.
  The preceding event may already be gone. The receipt still proves
  the policy but cannot prove the pause, selection or completion at
  that revision. Resolve the original operation through its receipt
  and compare the event kind and digest on opening and delivery.
  Pruning removes it with its event. This detects accidental damage.
- The same normalized value needs no new version. Check ownership and any
  supplied control version first. A requested recheck owns its version.
  Wait under the usual busy budget for a different policy. Preserve the
  selection, run intent, space suspension and damage history. A reader
  still needs its original control version.
- The application can observe a new command before the old gate closes.
  Serialize local withdrawal with fresh grants. An uncertain edit may
  already have committed. Withdraw in that case too. Never repeat the
  external action on the authority of a receipt.

## Which measurements survive

A ratio that once reached its threshold can fall when the download
continues. A completion condition can also cease to hold after a new
selection. Re-evaluating only the latest totals would allow a second start.

Prepare a stop from each proposed seal, including a periodic capture or
drain. Check the task again in the transaction. Bind the first sufficient
reason and its revision and event sequence to the original instruction.
An alternative records the first sufficient term in canonical order.
A conjunction records one simultaneous result. This survives rotation of
the two checkpoint slots and pruning. Only a different policy starts a
new decision. The task's cumulative counters continue.

A live observation can precede a successful seal. No display state
certifies drain. After a crash an open seal has an unknown tail. Between
a new seal and its live report, the original registered session can still
supply the exact totals at that seal. A successor registration cannot
cover it. The [tests](../evidence/managed-uploads.md) include both cases.

A disabled policy still needs a readback to find an older upload gate.
If the disk failed first, the native call fences the gate and the
[driver](../../drivers/ito-libtorrent/src/backend/transfer/sharing.rs)
keeps the precise persistent error for the worker. Consuming a one-shot
error here could lose an uncertain sync before shutdown.

## Rejected

A writer-only setter cannot serve a paused addition, and a restored
writer permission would bypass network confirmation. A separate mutable
profile setting would also lose historical subscription order. Keep one
task view and the existing checkpoint and delivery budgets.
