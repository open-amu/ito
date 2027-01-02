# File selection

## Entry

- Domain: [selection.rs](../../crates/ito-domain/src/selection.rs), [selection/confirmation.rs](../../crates/ito-domain/src/selection/confirmation.rs), [task/selection.rs](../../crates/ito-domain/src/task/selection.rs)
- Port: [files/selection.rs](../../crates/ito-ports/src/files/selection.rs), [control/selection.rs](../../crates/ito-ports/src/control/selection.rs)
- Runtime: `Files::select` in [files/selection.rs](../../crates/ito-runtime/src/files/selection.rs), then `Controls::drive_selection`
- Storage: [selection.rs](../../adapters/ito-sqlite/src/selection.rs), [control/selection.rs](../../adapters/ito-sqlite/src/control/selection.rs)
- The driver installs priorities in [backend/transfer/selection.rs](../../drivers/ito-libtorrent/src/backend/transfer/selection.rs) and switches mappings in [disk/reselection.rs](../../drivers/ito-libtorrent/src/disk/reselection.rs).
- A [file preference](../../crates/ito-ports/src/files/preference.rs) identifies positions
  in the ordered selection. [Reconstruction](../../adapters/ito-sqlite/src/projection/settings.rs)
  clears it on an explicit new choice, including a subsequently refused choice.
  A handoff of the same group preserves it. Only the [driver](driver.md)
  expands those positions into native slots.

## Owns

The immutable content layout, the versioned choice of files, its physical reservations, and
the confirmation by a full priority readback from the live writer.

## File progress

[Managed file entries](../../crates/ito-profile/src/torrent.rs) use the
[admission names](../decisions/torrent-names.md) and [exact seal](../../adapters/ito-sqlite/src/checkpoint/files.rs).
The [picker](../../crates/ito-runtime/src/checkpoint/picker.rs) computes the same
[payload intersections](../../crates/ito-domain/src/selection/progress.rs) on live samples.
Recheck the binding, choice and seal serial. A stale picker cannot supply old counts.
A rejected replacement can restore the previous confirmed choice.

[Displaced choices](../../adapters/ito-sqlite/src/selection/displaced.rs) can supply
unknown file counts after a refusal with no send or fallback. Retain the command.
[Probe](../../crates/ito-profile/src/session/retirement.rs) the group before a normal
retirement, then [audit](../../crates/ito-profile/src/coordinator/admission/inherited.rs)
the entire group before dispatch. Recheck the source and handoff inside the dispatch
transaction. [Rebuild](../../adapters/ito-sqlite/src/projection/read/retirement.rs)
only the inherited first version. A newer choice supersedes the dormant group.

## Piece layout

[Routes](../../crates/ito-ports/src/files/routing.rs) maps pieces intersecting the
selection for [disk writes](../../drivers/ito-libtorrent/src/disk/write.rs),
[native reads](../../drivers/ito-libtorrent/src/disk/read.rs),
[reselection](../../drivers/ito-libtorrent/src/disk/reselection/staged.rs) and
[direct playback](../../crates/ito-runtime/src/playback/direct.rs). A selected file
uses file-relative offsets. Unselected neighbours use absolute torrent offsets in
the sparse boundary file. Only virtual padding can supply zeros without a read.
Keep every slice of the piece through verification, then deliver just the requested range.

Before a new writer is dispatched, the [inherited group](../../adapters/ito-sqlite/src/selection/inherited.rs)
rebuilds the predecessor's default choice under the successor's own key and live claims.
A [direct grant](../../adapters/ito-sqlite/src/playback/direct.rs) also requires
stored metainfo, sealed coverage of every piece overlapping the requested file and [writer absence](../../crates/ito-domain/src/task/checkpoint.rs).
Replacing the default withdraws that authority even if both versions are one.

## Must not break

- [An addition](commands.md) binds selection one to its create receipt. [Rebuild](../../adapters/ito-sqlite/src/selection/add.rs)
  authenticates the first intent and its members after trimming, including on a released task.
  Never count the initial choice or pause as another command. Independent creates can have no selection.
- [Queued choices](../../adapters/ito-sqlite/src/selection/preselection.rs) authenticate the stored
  content before pinning and at commit. Replacing a pending explicit choice requires a paused
  task and no dispatch attempt in this execution. [History](../../adapters/ito-sqlite/src/selection/validate/history.rs)
  checks the receipt and order of each version. Superseded versions have no writer outcome.
- [Retirement](../../adapters/ito-sqlite/src/checkpoint/restart/retirement.rs) keeps the default
  in the predecessor and transfers all claims. The first explicit choice starts at version one.
  [Dispatch](../../adapters/ito-sqlite/src/projection/apply.rs) copies the default with its grant
  only if the successor has no explicit choice.
- The [first confirmation](../../crates/ito-domain/src/task/checkpoint.rs) on a successor
  requires a [recheck](../decisions/full-recheck-after-restart.md) at any version.
- A new choice counts only after the original writer read back every priority for that exact version.
- Before the grant, [check the registered root](../../crates/ito-runtime/src/control/selection.rs)
  before pinning and again before rejecting denied pins. An [unavailable root](../../tests/contracts/selection/rejection/pinning.rs)
  leaves the requested choice intact. A different verified root still fails authorization.
- Before reset or priority assignment, [prepare the exchange](../../drivers/ito-libtorrent/src/backend/transfer/selection/exchange.rs).
  The [file adapter](../../adapters/ito-fs/src/write_handle/managed.rs) retains the old
  group until acceptance. The [disk](../../drivers/ito-libtorrent/src/disk/reselection/exchange.rs)
  changes pins, routes and coverage together. No path lookup follows acceptance
  to install these pins. Adapters without preparation use [direct installation](../../drivers/ito-libtorrent/src/backend/transfer/selection/install.rs).
- A root outage retains the original candidate for another audit. A reset can
  wait for its own flush. A [refusal](../../drivers/ito-libtorrent/src/backend/transfer/selection/refusal.rs)
  requires an unchanged picker and closure of the unused group. Transfer stays
  fenced until readback. A [stop](control.md) may supersede that action.
- During a paused change, an [unavailable read](../../drivers/ito-libtorrent/src/disk/reselection/staged.rs)
  waits if the pin audit is busy or the lease cannot be verified. Keep the
  [read position](../../drivers/ito-libtorrent/src/backend/transfer/selection/verification.rs)
  on either side of reset. Never repeat a failed boundary write or a native submission.
- A [busy read after reset](../../drivers/ito-libtorrent/src/disk/tests/reselection/failures.rs)
  keeps the same candidate fenced until a later owner turn.
- A [temporary path change](../../drivers/ito-libtorrent/src/disk/tests/reselection/paths.rs)
  can defer the same post-reset read under the owner's audit backoff.
  All pieces share one retry budget. Each contributing [pin](files.md)
  must pass a new audit on every attempt before native verification.
- After submission the [ticket policy](../../drivers/ito-libtorrent/src/backend/transfer/tickets/policy.rs)
  has a separate allowance shared by all native reads and writes for the
  choice. A busy audit or a displaced root or lock spends neither allowance
  and can also hold a flush. Keep the original request and
  wait for native verification before inspecting the choice. See
  [changed paths](../decisions/retire-changed-paths.md).
- Before reset, a failed copy can still preserve the old picker. After reset,
  an [unreadable candidate](../../tests/contracts/libtorrent/reselection/unreadable.rs)
  loses only that piece. Continue verifying later pieces and require the
  original priority readback. Stop can still supersede the pending choice.
- A rejection withdraws the pending choice only. An unknown result is not a rejection.
- Changing files on a running writer needs a confirmed pause first (`PauseRequired`).
  After a failed disk ticket the [profile](profile.md) can carry a new unsent
  choice to a different execution without changing the interrupted picker.
- Files chosen earlier stay reserved and protected until release. After release the historical
  mapping is still checked even if the successor never acquired a binding.
- A new mapping drops old block coverage. Retained bytes count again only after native verification.
- Retain every native slot, including padding and hidden links. Compare all priority pages before activation. A magnet has no selection until its metadata is verified.

## Missing selected members

[Inspection](../../crates/ito-profile/src/coordinator/admission/recheck.rs)
requires the owner's current grant and no attempt. A
[replacement](../../crates/ito-runtime/src/files/replacement.rs) owns
the ordinary permit and the complete group. Preserve at most one candidate
while the store refuses a write. Retry the original pins and grant on the
same snapshot. After a lost reply check the next scan's revision first.
Release the reservation before removal or shutdown. The
[physical update](../../adapters/ito-sqlite/src/selection/saved/replacement.rs)
keeps the logical mapping and unselected spellings. See
[interruption coverage](../evidence/replacing-missing-files.md).

## Tests

- [Cross-file reads and boundary repair](../../tests/contracts/libtorrent/playback/direct.rs), [v2 and hybrid layers](../../tests/contracts/libtorrent/playback/direct/layers.rs) and [full recheck by a fresh writer](../../tests/contracts/libtorrent/playback/direct/repair.rs)
- [After release](../../tests/contracts/selection/checkpoint/shutdown/retirement/released.rs)
- [selection.rs](../../tests/contracts/selection.rs) and `tests/contracts/selection/`
- [Before dispatch](../../tests/contracts/files/preselection.rs), [kill before dispatch](../../tests/faults/managed/metainfo.rs)
- [Replacing a queued choice](../../tests/contracts/files/preselection/replacement.rs)
- [Paused selection after retirement](../../crates/ito-profile/src/coordinator/tests/reselection.rs),
  [kill after reselection](../../tests/faults/profile/owner.rs)
- [After a refusal](../../tests/contracts/selection/checkpoint/restart.rs),
  [surviving files](../../tests/contracts/libtorrent/profile/survivors.rs)
- [Root outage after a grant](../../tests/contracts/libtorrent/control/outage.rs)
- [Outage between native tickets of a single piece](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/retry.rs)
- [Candidate deletion after a grant](../../tests/contracts/libtorrent/control/deletion.rs)
- Real driver: [libtorrent/reselection.rs](../../tests/contracts/libtorrent/reselection.rs)
- Crash: [selection.rs](../../tests/faults/selection.rs), [offline/interruption.rs](../../tests/faults/offline/interruption.rs)
