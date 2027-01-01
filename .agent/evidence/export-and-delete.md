# Export and deletion checks

2027-01-01. macOS arm64, local APFS, debug builds. Commits `6366b520` through
`3d33929f` on parent `4f63b911`. These are focused checks of the
[implementation](../map/export-and-delete.md) and its [recovery decisions](../decisions/export-and-delete.md).

## Eight forced exits

The [parent process](../../crates/ito-profile/src/fixture/interruption.rs)
waited for the child to report the selected point, killed it with SIGKILL and
checked termination. Each case reopened the same profile twice and shut down
cleanly each time. The [copy fixture](../../crates/ito-profile/src/export/tests/interruption.rs)
used a retired writer and checked all 16,384 original bytes on both reopens.
The [deletion fixture](../../crates/ito-profile/src/profile/deletion/tests/interruption.rs)
used an empty payload and waited for all three member results.

| Last observation before the kill | Result on both reopens |
|---|---|
| Copy prepared | Published, exact bytes |
| Rename authorized, before the call | Conflict, destination absent |
| Renamed, before confirmation | Published, exact bytes |
| Deletion pending after release | Removed, original name absent |
| Isolation authorized, before the call | Skipped, original empty file intact |
| Isolated, before recording the result | Removed, original name absent |
| Erase authorized, before the call | Skipped, original name absent |
| Erased, before recording the result | Unknown, original name absent |

The [copy table](../../crates/ito-engine/src/export/tests.rs) covers three phases
and three observations. The [deletion table](../../crates/ito-engine/src/deletion/tests.rs)
covers seven phases, four observations and both acknowledgement states.

## Copy checks

- [Playback](../../crates/ito-profile/src/playback/tests/completion/export.rs)
  initially returned zero bytes as a successful EOF after an empty source was
  replaced. The reader now checks physical custody there too. A finished member
  of an incomplete selection could be read. Unselected and unfinished files
  could not. [Live and direct copies](../../crates/ito-profile/src/export/tests.rs)
  rejected same-length changes on inspection and preserved the original.
- [Destination checks](../../adapters/ito-fs/tests/export/custody.rs) first
  accepted a change to bytes already hashed. Reopening after sync detected the
  change. The tests also rejected a replaced parent, a replacement with equal
  bytes and competing reservations. The [APFS clone test](../../adapters/ito-fs/src/os/unix/export/tests.rs)
  initially fell back on a system provenance attribute. It passed with matching
  inherited provenance and kept unrelated attributes out of the copy.
- [Interruption checks](../../crates/ito-profile/src/export/tests/interruption.rs)
  observed `Busy` for a concurrent call. Before issue, cancellation, revocation,
  a pause and shutdown returned `Cancelled`, `Unauthorized`, `StalePlan` and
  `Closed` respectively. No target appeared. A late refusal initially returned
  `Busy` after issue. It now returns `OutcomeUnknown`, as did cancellation after
  rename. A fresh inspection settled the renamed copy.
- [SQLite recovery](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add/export/recovery.rs)
  kept the 4,096th record usable after reopen and refused a new destination
  with `QuotaExceeded` at lookup and commit. Missing or changed records,
  obsolete grants and a displaced history could not grant another rename.

## Removal, cleanup and restore

- [The managed tests](../../crates/ito-profile/src/profile/deletion/tests.rs)
  refused stale versions and revoked reviews. Repeated confirmation returned
  the accepted version. An outstanding reader returned `ReaderClosed` with
  its buffer unchanged. A locked, deselected file stayed pending while another
  file was removed. Shutdown completed and cleanup resumed after reopening.
- [File checks](../../adapters/ito-fs/tests/deletion/conflicts.rs) rejected a
  different leaf, substituted parent, extra link and a late arrival. A reply
  initially reported isolation when another entry arrived during sync.
  [Reinspection](../../adapters/ito-fs/src/root/deletion.rs) now checks both
  sites again. [Internal cleanup](../../adapters/ito-fs/tests/deletion.rs)
  retained the lease, directory, payload and unknown neighbours.
- [A new claim](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add/deletion/cleanup/custody.rs)
  initially let an already read plan advance after another task had acquired
  its file token. The same commit now returns `StalePlan` and the unrelated
  checkpoint can still progress. [Revision checks](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add/deletion/cleanup.rs)
  blocked delayed replies even after a refusal returned the member to its
  earlier phase.
- [SQLite restore](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add/deletion/cleanup/restore.rs)
  initially reported four unfinished phases as live work after restore.
  They now report `Unknown`. Terminal results survived. Reusing the same
  task, member and queue numbers still rejected an old plan with `WrongEpoch`
  or `StalePlan`.
- [Restoring a paused backup](../../tests/contracts/libtorrent/profile/restore.rs)
  after ordinary removal and cleanup initially failed to converge. With
  independent exit proof, missing or replaced support files now blocked
  dispatch on files. Removal skipped the old pair. A fresh addition used
  different files and a new group. Without exit proof the test requires the
  restore barrier to remain closed.
- [Concurrent removal and shutdown](../../crates/ito-profile/src/session/turn/tests.rs)
  first returned `Storage(Unavailable)` after a failed open before the first
  grant. Ordinary removal and confirmed deletion both passed with either a
  missing or a replaced boundary file. A zero wait returned `TimedOut` while
  the worker was held. Releasing it produced `Clean` and the expected cleanup
  on reopen. All 11 focused session, root and deletion tests passed.

## Additional review

- The [final scan](../../crates/ito-profile/src/export/tests/interruption.rs)
  initially let a same-length change after issue become visible at the
  destination. The exclusive pin now covers a full digest and revalidation
  before rename. Cancellation, pause, revocation and shutdown during that
  scan left the destination absent. All 19 file adapter export tests passed.
- An oversized review returned `StalePlan` after copying unbounded caller
  input. [Consent](../../adapters/ito-sqlite/src/deletion/consent.rs) now
  checks lengths before queuing constant-size evidence. The transaction
  compares ordered members one at a time. All ten SQLite cleanup tests passed.
- In a disconnected Linux arm64 container the 19 export and ten deletion
  filesystem tests passed. So did 28 managed tests including real child
  exits. These tests used a fresh build directory after discovering that
  switching to an older generated header set rejected a stale include.
- [A lost deletion reply](../../crates/ito-runtime/src/service/tests/deletion.rs)
  returned a generic receipt with the same task and window even though it
  belonged to a different intent. `d99371f3` preserves `OutcomeUnknown`.
  Only replay with the original consent can confirm acceptance.
- On macOS [a superseded restart](../../crates/ito-profile/src/coordinator/slots/tests/registration.rs)
  returned `StalePlan` instead of `UnmatchedBinding` while joining. At
  `6366b520` all 33 slot tests passed. The old binding, claim and two
  network shares survived the failed shutdown.

- At `e83759ab` [waiting for a parent lock](../../crates/ito-profile/src/export/tests.rs)
  occupied the only copy slot. One retry deadline now releases the slot before
  sleeping. All 12 export tests passed on macOS arm64 APFS.
- The [grant plan](../../adapters/ito-sqlite/src/deletion/grant/tests.rs) on
  SQLite 3.55.0 materialized every managed manifest for one member at
  `1e90095a`. A correlated lookup retained the count and ownership checks.
  Both reopen and cleanup use indexed lookups. The regression passed in 0.19 s.

The original [folder contract](../../tests/contracts/libtorrent/profile/deletion/folder.rs)
sometimes saw an absent support file at close on macOS arm64. Forcing
the coordinator to finish on reopen reproduced it. Both internal entries
had reached Removed. A release confirms writer exit and relinquishes the
claim. It does not keep the next cleanup turn from running. At `d37f8f5d`,
outside readers pin surviving support files through all original assertions.
After they close, reopen and check both terminal records, the empty stamped
container, the original payload and any moved files. All 21 profile
deletion contracts passed. No timeout or production delay changed.

## Exact spelling across a kill

Windows Release at `3178f845` returned `Storage(RequestConflict)` instead of
`Published`. Only the child used a forward slash. The [digest](../../adapters/ito-fs/src/export.rs)
covers the exact spelling. Equivalent names share one slot. A doubled separator
on APFS reproduced the same failure. Passing the parent's OS string passed
three rounds. Before each recovery the fixture also checks that the alias is
refused. The stamp and all original recovery assertions are unchanged.

## Limits

Local Windows checks used MSVC cross-compilation only. These results do not
establish runtime behaviour on Windows, support for a particular
Linux volume, durability after power loss or disk removal, or mobile device
behaviour. They do not cover HTTP publication.
