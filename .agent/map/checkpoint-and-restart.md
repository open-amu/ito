# Checkpoints, restart and recheck

## Entry

- Port: [checkpoint.rs](../../crates/ito-ports/src/checkpoint.rs) (`CheckpointDriver`), [checkpoint/store.rs](../../crates/ito-ports/src/checkpoint/store.rs), [checkpoint/exit.rs](../../crates/ito-ports/src/checkpoint/exit.rs) (`SessionExit`), [checkpoint/settlement.rs](../../crates/ito-ports/src/checkpoint/settlement.rs) (`SessionExitStore`)
- Runtime: [checkpoint.rs](../../crates/ito-runtime/src/checkpoint.rs), with `capture`, `periodic`, `restart`, `recheck`, `completion`, `sharing`, `restart_after_exit`, `release_after_exit` in its children
- Planning: [checkpoint.rs](../../crates/ito-engine/src/checkpoint.rs)
- Domain: [task/checkpoint.rs](../../crates/ito-domain/src/task/checkpoint.rs)
- Storage: [checkpoint.rs](../../adapters/ito-sqlite/src/checkpoint.rs), record format in [checkpoint/record/slot.rs](../../adapters/ito-sqlite/src/checkpoint/record/slot.rs), exits in [checkpoint/exit.rs](../../adapters/ito-sqlite/src/checkpoint/exit.rs)
- Driver: [backend/transfer/checkpoint.rs](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint.rs)

## Requested checks

[The client](../../crates/ito-profile/src/client/selection.rs) coalesces
an outstanding check under the same edit reservation as selection.
[The request](../../crates/ito-domain/src/task/recheck.rs) survives
retirement. An old seal cannot complete a newer request.
[Dispatch](../../crates/ito-domain/src/task/create.rs) requires a new
paused picker even on the first execution. No previous generation means
no historical gap to charge. [Admission](../../crates/ito-profile/src/coordinator/admission.rs)
routes a retired completion to the [direct worker](playback.md) or
[inspects missing files](selection.md#missing-selected-members) before a fresh writer.
If a file disappears on the way to pinning, retire and inspect again.
[Receipts and outcomes](../../adapters/ito-sqlite/src/open/schema/catalog/recheck.rs)
must still match after pruning. See [evidence](../evidence/requested-recheck.md).

## Record selection progress

[Record completion](../../crates/ito-runtime/src/checkpoint/capture.rs) takes a fresh running
fence when the picker first reports a complete choice that differs from the record.
[The result](../decisions/recorded-completion.md) travels with a seal or sharing change.
A change in bytes alone follows the normal cadence. The [domain calculation](../../crates/ito-domain/src/selection/progress.rs)
uses the same distinct pieces for a live sample, the plan and verification of a decoded seal.
Transfer the recheck worker into retirement so [contrary evidence](../../crates/ito-runtime/src/checkpoint/progress.rs)
survives the loss of the cursor. [Check the seal](../../adapters/ito-sqlite/src/checkpoint/record/completion.rs)
against its original bitmap, even while a pending replacement hides the result.

A full recheck of an incomplete selection can miss pieces that were never present.
Count missing logical bytes in the worker measurement across cursor releases. Discard
the result on unconfirmed metainfo or when missing bytes exceed all candidate bytes
from piece zero minus the sealed verified count. For a complete selection or a scan
of just the saved pieces, the allowance is zero. A single damaged piece within the
allowance may remain undetected until the scan finishes and the new seal replaces the old one.

An [interrupted default](../../tests/faults/profile/steps/inheritance.rs) can carry the
result through another handoff without transferring the previous writer's permissions.
If a [direct read](playback.md) disproves that result,
[withdraw the progress](../../crates/ito-domain/src/task/checkpoint.rs) without advancing the serial
or changing the intent. Keep the earlier meter. The [next recheck](../../crates/ito-runtime/src/checkpoint/recheck.rs)
scans the entire effective choice, even after another interruption. Its first seal can collect the old
bitmap while the [invalidation](store.md) survives.

## Retire one writer

[Retirements](../../crates/ito-runtime/src/checkpoint/retirement.rs) gathers a
[RetirementProof](../../crates/ito-ports/src/checkpoint/retirement.rs).
`retire` shares the [shutdown fence](../../crates/ito-runtime/src/shutdown/closing.rs).
Keep the worker across `Busy` retries. An accepted pause or resume during the drain
travels with the replacement. Serialize selection and removal with closure.

- An interrupted recheck still drains and flushes the paused picker. Discard the partial
  sample. Direct `ManagedShutdown` still requires a seal for a confirmed selection.
- An [unsent choice](../../tests/contracts/selection/checkpoint/shutdown/retirement/unsent.rs)
  can travel without a new grant. Flush only the installed picker.
- For an [unsent pause](../../crates/ito-profile/src/coordinator/tests/root.rs), the shutdown
  fence still drains the writer. [RetirementPause](../../crates/ito-ports/src/checkpoint/retirement.rs)
  records why the sample was discarded. A resume while closing or draining can change
  intent without converting that flush into a seal. Check the original binding,
  revision and grants before transferring custody.
- Missing or [changed paths](files.md#missing-task-folder) can fail the final audit.
  For [unsealed retirement](../../crates/ito-runtime/src/shutdown/closing/retirement.rs),
  the original driver must confirm its own audit failure, join the native session,
  close every handle and verify gateway cleanup. This proof cannot certify a checkpoint
  or settle an unanswered call. Even the first flush can fail before picker
  installation. A pending choice still requires the original driver's proof.
- In live retirement, an unavailable root lookup or drain lease returns Busy at
  that operation. A second path lookup can race the return of the directory.
  [Root verification](../../crates/ito-runtime/src/files.rs) distinguishes an
  inaccessible registration from a verified wrong token. Preserve independent
  driver, sync and transaction failures.

Hold the exclusive group lease through the [transaction](../../adapters/ito-sqlite/src/checkpoint/retirement.rs).
If no selection was ever confirmed on this writer, reject any checkpoint for it.

[Task::retire](../../crates/ito-domain/src/task/checkpoint/retirement.rs) keeps the
claims and latest requested files on an unsent execution. While the task is paused, the user can
[replace a queued choice](../../crates/ito-profile/src/coordinator/tests/reselection.rs)
again before the first dispatch. The successor must verify priorities and recheck its
[first effective selection](../../crates/ito-domain/src/task/checkpoint.rs) in full.
Refusals can consume earlier versions without verifying any data.

## Which call to use after a process died

| State of the task | Call |
|---|---|
| Sealed checkpoint, controls settled or only being inspected | `restart` |
| Unanswered reselection, or a restart whose create was never answered | `restart_after_exit` for the previous confirmed files with a seal, `retire_after_exit` to keep the latest request pending |
| Removed, writer or create never settled | `release_after_exit` |
| First create never answered, not removed | `retire_after_exit` |
| No intact checkpoint for the choice | `retire_after_exit` |

The `*_after_exit` calls need three proofs at once: an independent survey that the exact old
session exited, an unused successor registration on the same instance with a higher epoch,
and exclusive custody of the whole file group. For in-process drivers follow the
[process lifetime lock](recovery.md#process-lifetime-lock). Details in
[exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).

## Must not break

- A checkpoint only suggests what to rehash. Only the new writer's own verification counts as possession.
- [Plan every selected piece](../../crates/ito-engine/src/checkpoint/recheck.rs) for registered
  torrents, even on a direct restart with an unchanged format. See [why](../decisions/full-recheck-after-restart.md).
- The [worker](../../crates/ito-runtime/src/checkpoint/recheck.rs) supplies one shared candidate
  set and 10 ms per [page](../../crates/ito-ports/src/checkpoint/recheck.rs). Count only its
  selected bytes before `next`, once, including a prefix followed by a refusal. Poll the same
  pending submission. A new worker takes the ordinary cursor and completed priority ranges.
  [Prioritize a file](playback.md) without losing the unvisited prefix. Only freshly verified pieces can reach a reader.
- Group consecutive [short pieces](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint/restart/page.rs)
  within a turn. Check all pins once after reading lengths. A failed audit leaves the cursor
  before the whole run. If length is unknown, retry an unavailable read on the same audited pins.
  Never classify a missing root as empty data. See [coverage and flushing](driver.md#must-not-break).
- A live writer under recheck cannot resume or change priorities before sealing. Removal still works.
  A [choice before dispatch](selection.md) has no live picker yet.
- A restart keeps task ID, files, control version and long-term intent, and starts selection versions from 1.
- `restart` returns the last source even across several deaths. A generation that never sealed adds nothing.
- An exit witness never invents a reply, a stop page, a binding or a rejection. A late reply stays isolated.
- `periodic` samples at most once per 30 seconds and binding, and defers one second for control or sharing.
- Two records are kept per execution. A named final serial is never replaced by the older record.
- Limits: 2,097,152 pieces, 256 KiB per encoded bitmap.

## Tests

- [selection/checkpoint.rs](../../tests/contracts/selection/checkpoint.rs) and its folder, [libtorrent/checkpoint.rs](../../tests/contracts/libtorrent/checkpoint.rs)
- [Writer retirement](../../tests/contracts/selection/checkpoint/shutdown/retirement.rs), [lost change](../../tests/contracts/selection/checkpoint/shutdown/retirement/exit.rs), [exit during first create](../../tests/faults/managed/process_lock/successor.rs)
- [Recheck the remaining files after a refused choice](../../tests/contracts/libtorrent/profile/survivors.rs)
- [Refused pages and accounting](../../tests/contracts/selection/checkpoint/picker/pages.rs),
  [one audit per run](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/restart/runs.rs)
  and [writes between seal and kill](../../tests/faults/profile/steps/completion.rs)
- [Pause, removal, close and root outage during reopen](../../crates/ito-profile/src/playback/tests/transfer/recheck.rs)
  and [short reads on the original pins](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/restart.rs)
- [Legacy supply](../../tests/contracts/selection/checkpoint/metainfo.rs), [same layout with different content](../../tests/contracts/libtorrent/checkpoint/compatibility.rs)
- Crash: [checkpoint.rs](../../tests/faults/checkpoint.rs), [offline.rs](../../tests/faults/offline.rs) with `gate`, `removal`, `continued`, `inheritance`, `creation`
