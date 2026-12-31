# Managed addition and desired-state controls

2026-12-30, macOS arm64, offline debug. Starting at fcbbb881 the public
addition test and [killed client](../../tests/faults/profile/add.rs)
could not import AddOptions, FileChoice or HostTaskId. Repeating a pause
or retrying a local read suspension returned UnchangedIntent. Repeating
a queued selection advanced the control version from three to four.

- [Store interruption](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/atomic.rs)
  suppressed 17 writes individually. Each failure rolled back the entire
  group. A lost successful commit returned its original receipt once.
  Killed a real process with dirty WAL pages before commit and immediately
  after commit before replying. Two reopens found zero or one addition.
- [Initial choice](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add.rs)
  covered both starting intents, eight changes before dispatch, lost grant
  delivery, late and repeated readback, retirement at version one, removal,
  release, restoration and trimming. A substituted request ID and an
  unearned resume initially survived startup. Both are now rejected.
- [Private windows](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add/windows.rs)
  replaced only the failed internal reservation under a two-slot limit.
  Independent creation and a second principal both committed. Replaced
  requests expired. Checked interruption with just one slot. At the
  encryption barrier, killing the process formerly left QuotaExceeded.
- [Source admission](../../tests/contracts/libtorrent/profile/keys/add.rs)
  tested 64 consecutive key refusals, one pending window, successful unlock
  and replay. Four clones agree on an accepted choice or report conflict.
  A late key cannot outlive revocation. A close timeout cannot hide a
  successful admission. A full 128-source batch with 256 selected files
  initially returned OutOfRange. Charge only the initial group, without
  prior path reservations. Require all 128 encrypted rows. Reject 129.
- [Pin races](../../tests/contracts/selection/admission/add.rs) reproduced
  allocation after revocation and two visible files after one Busy.
  Six tests verified unchanged directory membership at revocation, a
  single identity on retry, replacement refusal, no held descriptors,
  stop during ordinary saturation and release of credits on cancellation.
- A change to the outer encoding originally replayed a different title.
  A canonical alias now matches, a different encoding conflicts even
  [after release](../../tests/contracts/libtorrent/profile/saved.rs).
- [Managed commands](../../crates/ito-profile/src/client/intent/tests.rs)
  and [profile admission](../../crates/ito-profile/src/profile/tests/admission.rs)
  exercise stale versions, duplicate choices, grant loss, shutdown and
  reconciliation of unknown outcomes. The 44 focused checks included a
  simulated full output, actual retirement and recheck. No new writer
  until the prior claim was safe.

No platform vault, actual full disk, power loss, device, ejection or public
traffic in these checks. Killing a process does not model lost disk writes.
Empty unclaimed candidates may remain after interruption.

At 1277f9ac, quiet macOS arm64 release, single thread, 3 profile tests
and 7 contracts passed, including the process cuts. One paused addition
of 256 files from 257 took 1,134 ms. Listing after 256 renames took
19.69 ms and replay took 0.65 ms. At 128 encrypted sources of 4096 bytes
and 256 selected files, addition took 1,199 ms and replay 2.04 ms.
Listing all 8192 files took 12.59 ms. Single observations with synthetic
keys, no transfer. All 426 SQLite unit tests passed in debug.

## Rebuilding the events table

The PR migration comparison from 572230e3 failed at 7d365c30 because the
invalidation guard had moved out of 040. Keep 040 unchanged. Rebuilding
events in [043](../../adapters/ito-sqlite/migrations/043_host_tasks.sql)
drops its original guard with the old table. Install the equivalent guard
on the new table under its own catalog name. A conflict there first
[allowed an upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs).
Both guard collisions now roll back the complete upgrade. Catalog, v16
upgrade and direct invalidation checks passed together, 22 cases in
macOS arm64 debug. The migration comparison passed unchanged.
