# Voluntary checks under managed custody

macOS arm64, debug, offline, 2026-12-31 UTC. Changes after 7d365c30.
See the [decision](../decisions/requested-recheck.md), [complete files](direct-recheck.md),
[physical replacement](replacing-missing-files.md) and [recovery checks](recovery-reviews.md).

## Request and handoff

- [An incomplete download](../../crates/ito-profile/src/coordinator/tests/recheck.rs)
  initially returned `Storage(InvalidPlan)`. A paused unsent task with a
  user-supplied byte said `session did not progress`. Its first dispatch
  failed reconstruction. After fixing the paused grant the verified piece
  still failed to seal with `InvalidSharingHistory`. A first-generation
  scan has no earlier writer. Both cases passed after fixing the accounting.
- Two injected refusals after creation yielded a third suffixed path instead
  of the first. Rechecking the candidate under exclusive custody keeps one
  new object. Removal while refused or shutdown before commit returns the
  lease and the ordinary memory charge. Nothing adopts an unclaimed file.
- Moving a file after inspection before selection left a paused request
  stuck. The confirmed refusal now forces retirement. One successor found
  the foreign file, created a different file and sealed an empty result.
  With an intervening pause the same refusal created no file.
- Moving a file after the final hash but before publication reported
  `AllVerified` instead of `Incomplete`. The direct owner now checks its
  pins immediately before commit. The writer checks the full grant, choice,
  active scope and plan. [The foreign object](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/interruption.rs)
  and moved bytes both survived. All 28 native profile cases passed together.
- [An old task](../../tests/faults/profile/legacy.rs) lacking a torrent got
  `Storage(Unavailable)` instead of `Missing`. All twelve native cases
  covering legacy tasks, restore and three cuts of a check passed together.
  [Two reopens per cut](../../tests/faults/profile/recheck.rs) preserved
  intent, replacement identity and one receipt per accepted command.

- At `429f56fe` the [shortened file](../../crates/ito-profile/src/coordinator/tests/reselection.rs)
  comparison saw revision 16 instead of 15. Observing the paused binding
  preceded its checkpoint. Capturing both sides of that flush reproduced
  serial 1 to 2 and revision 15 to 16 in both tests, with control version 2
  throughout. Compare the whole task after the exact paused checkpoint.
  The duplicate also leaves the next request slot for the independent
  recheck. Both cases passed three times, including nine handoff tests
  together. No change to the flush, writer lifecycle or deadline.

## Rebuild and recovery

- [Decision table](../../crates/ito-engine/src/commands/recheck/tests.rs)
  covers empty, ready, dispatched, uncertain, bound, rejected, removed,
  contradictory, frozen, repeated and stale requests. A late writer freezes
  the new request. [The original attempt](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/recheck.rs)
  needs proven non-execution to retry. The paused retry got `NotReady`
  and recovery suggested retention. An ordinary retry after cancellation
  lost the first grant's full scan barrier after pruning. Preserve the most
  recent dispatch obligation separately from the active control version.
- Pruning allowed an idle request with no result. Substituting a former
  dispatch for the [next check](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add.rs)
  was accepted too. A forged end at the binding revision survived a second
  probe. Check the current attempt, intent, version and seal on load and
  on open. Prevent the retained watermark from providing a new result.
  [A trigger conflict](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs)
  preserved the v16 database and backup. Two repaired opens kept the events.

No actual disk-full condition, abrupt power loss, public peers, external
storage removal or mobile device was part of these probes.

## Release checks

Quiet macOS arm64 release at e73de50c, one test thread. All 28 profile
checks, 12 managed contracts and the two extra reauthorization and root
move checks passed. Eight download sessions retained their pickers, a
ninth direct group waited for one of eight places, and eight windows
held all 64 MiB. Returning one window let the same worker proceed.
One sparse selection covered 49,152 logical bytes. Three terminations
of a paused check and two post-restore cuts preserved the expected
versions, file identities and barrier on both reopens. No live transfer.
