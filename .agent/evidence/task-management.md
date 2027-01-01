# Managed settings, roots and queue recovery

2027-01-01, macOS arm64, APFS and debug builds. Root checks started at
`9592ff42` and `bf397808`. The joint checks use local changes on
`94319db2`, including the [step seven file owners](export-and-delete.md).
See the [path through the engine](../map/task-management.md).

The short IDs in these measurements are local builds before grouping
the step for review. Start from the corresponding published changes
below to inspect the code. The final PR includes all intervening fixes.

| Local build | Corresponding change in the review |
|---|---|
| `9592ff42` on `3154e586` | Manifest checks in `00c68e0d` on `66ca0fcc` |
| `9045868a`, `bf397808` | Selection in `b9b4be9d`, restore in `56d18a5d` including the truncation fix |
| `3318c3a0`, `98a52e2b` | Source batches in `95238568`, bridge in `34743497` |
| `94319db2` | Same as `34743497` except for the truncation fix and its test |
| Local edits measured on these builds | Claim checks in `e3b2da5b`, root routing in `729075a9`, tracker timing in `92d311c4` and settings in `571e8aa6` |

## Registered roots

- The first damaged header returned zero targets instead of Corrupt.
  The [manifest reader](../../adapters/ito-sqlite/src/files/roots.rs)
  checks the token and count, including when sizing a reservation.
  Opening without a claimed directory initially consumed the previous
  clean handoff. A post-backup claim also failed to veto replacement.
  [Startup](../../adapters/ito-sqlite/src/commit/tests/sources/roots/startup.rs)
  checks the held identities before either effect. This includes a
  removed task whose files have not yet been released.
- With a missing or inactive claim on the first root, restore still
  returned success when the other root was absent. Delay the corruption
  result until all readable claims have been examined. Both cases now
  leave the displaced database and process record intact. With both
  roots present a damaged original can be preserved but provides no
  inventory. The focused adapter replay passed 22 tests.
- The full macOS run and a Linux arm64 replay exposed a second failure.
  The damaged-original test still got a survey after truncation.
  On Btrfs, the main file changed from 4,096 bytes to seven while its
  1,314,312 byte WAL could supply page one. The same assertion passed on
  both systems after [inspection](../../adapters/ito-sqlite/src/open/restore/displaced.rs)
  checked the physical main file before journal recovery. A separate
  [test](../../adapters/ito-sqlite/src/open/restore/displaced/tests.rs)
  covers missing bytes, a missing whole page and a missing signature.
- [Claims after backup](../../adapters/ito-sqlite/src/commit/tests/sources/roots/startup/displaced.rs)
  first failed four of five refusals on local build `0baeb9d6`. A missing
  build record table, a damaged owner page, a lost application marker
  or an unknown WAL version hid readable claims. Check the exact claim
  tables independently of whole-store validation. The fifth case forces
  all pages into WAL before truncation. All five passed on macOS. The
  Linux arm64 Btrfs run passed 41 restore and root tests in 73.99 s.
  See `e3b2da5b`. Only complete stores can support a review.
- The existing repeated-separator contract failed with Storage(OutOfRange)
  before registration. Desktop Unix now [bounds the retained components](../../crates/ito-profile/src/options/roots/paths.rs).
  A run of 8,192 separators in either root no longer multiplies the path.
  Keep Windows and mobile spelling checks. On macOS, 17 root and option
  tests and eight saved-file contracts passed, including the 4,096 byte
  boundary and its successor. See `729075a9`.
- The [options](../../crates/ito-profile/src/options/tests.rs) tests first
  failed to compile without `additional_roots`. They cover the eighth
  and ninth root, overlapping trees and lock contention. A profile
  accepting two roots locked only the first in the first managed run.
  [Managed checks](../../crates/ito-profile/src/profile/tests/roots.rs)
  require both locks until shutdown. A forced exit before dispatch,
  changed default and two reopens preserve the original task and root.
  Reusing an application ID with another root is a conflict.
- In the [Unix outage fixture](../../crates/ito-profile/src/profile/tests/roots/outage.rs)
  moving a root did not interrupt a verified 16,384 byte write to the
  other. A substitute directory could not authorize shutdown. This is
  a path and lock test on a mounted volume. It cannot qualify physical
  removal, power loss or clean shutdown while a writer lacks its disk.
- [Cleanup and export](../../crates/ito-profile/src/profile/tests/roots/cleanup.rs)
  initially routed secondary files to the default path. Two reviews
  with identical relative names could originally show no directory.
  After swapping the default, each review names its own root and
  deletion leaves the other file in place. A missing released root
  defers only its own pending cleanup. The published export remains
  inspectable. All 12 root checks, six deletion checks and the live
  owner startup check passed together in 21.19 seconds.

## Ordered admission

- The first SQLite check failed with no `task_queue` table. A v16
  upgrade put an earlier reservation ahead of an earlier commit.
  Require creation order even after a reversed pair of reservations.
  A coalesced front move lost its order on rejoining the managed queue.
  [Scan tests](../../crates/ito-profile/src/coordinator/queue/tests/edits.rs)
  cover mixed watermarks, stalled tasks, playback and edited ranks.
- [Commit interruptions](../../adapters/ito-sqlite/src/commit/tests/queue/interruption.rs)
  force termination on either side of the transaction. The first leaves
  every position unchanged. The second keeps a single receipt and the
  new interval. A duplicate cannot undo a later move.
- [Managed admission](../../crates/ito-profile/src/coordinator/queue/tests/managed.rs)
  fills all eight places, cancels a promoted waiter, rejects a stale
  version and a foreign anchor, and shuts down during a refused move.
  After reopening, the first two returned places go to the designated
  tasks. A duplicate consumes no window. Existing writers stay in place.

## Settings and retries

The first SQLite and managed builds lacked `ConfigureTask` and
`configure_task`. A new event kind initially failed decoding as Corrupt.
A setting requires the matching receipt and the matching digest before
its event becomes visible. The joint SQLite run passed 34 tests in 22.61 s,
including [source replacement](task-sources.md), queue interruption and
the original and superseding [network actions](transfer-continuity.md).
The [managed interruption](../../crates/ito-profile/src/client/edit/tests/interruption.rs)
kills the process after accepting limits and preferences, before dispatch.
Both reopens keep the original selection and writer generation. Repeated
edits consume no request. A mixed queue, limits, upload and preference
sequence cannot dismiss a repair suspension.

The [tracker checks](tracker-edits.md) cover reauthorization, key rotation,
delayed responses and private denials. The [transfer checks](task-transfer.md)
cover native ordering, observations and wire measurements.
No test verifies personal address issuance by a private site or per-torrent
limits in a shared seeding session.

## Reproduce

Use `./tools/check.sh` and `./tools/check.sh native`. For a focused run
on this host after preparing the pinned dependencies:

```sh
cargo test --locked --offline -p ito-sqlite --lib -- commit::tests::sources::roots commit::tests::queue sources::trackers projection::settings open::restore::displaced
host=aarch64-apple-darwin
export CARGO_TARGET_DIR="$PWD/target/native/$host/debug/plain" ITO_LT_SANITIZER=""
cargo test --locked --offline --target "$host" -p ito-profile --features native --lib -- profile::tests::roots client::edit coordinator::queue status::trackers status::peers
```
