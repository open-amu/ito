# Checkpoints, restart and recheck

## Entry

- Port: [checkpoint.rs](../../crates/ito-ports/src/checkpoint.rs) (`CheckpointDriver`), [checkpoint/store.rs](../../crates/ito-ports/src/checkpoint/store.rs), [checkpoint/exit.rs](../../crates/ito-ports/src/checkpoint/exit.rs) (`SessionExit`), [checkpoint/settlement.rs](../../crates/ito-ports/src/checkpoint/settlement.rs) (`SessionExitStore`)
- Runtime: [checkpoint.rs](../../crates/ito-runtime/src/checkpoint.rs), with `capture`, `periodic`, `restart`, `recheck`, `completion`, `sharing`, `restart_after_exit`, `release_after_exit` in its children
- Planning: [checkpoint.rs](../../crates/ito-engine/src/checkpoint.rs)
- Domain: [task/checkpoint.rs](../../crates/ito-domain/src/task/checkpoint.rs)
- Storage: [checkpoint.rs](../../adapters/ito-sqlite/src/checkpoint.rs), record format in [checkpoint/record/slot.rs](../../adapters/ito-sqlite/src/checkpoint/record/slot.rs), exits in [checkpoint/exit.rs](../../adapters/ito-sqlite/src/checkpoint/exit.rs)
- Driver: [backend/transfer/checkpoint.rs](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint.rs)

## Which call to use after a process died

| State of the task | Call |
|---|---|
| Sealed checkpoint, controls settled or only being inspected | `restart` |
| Unanswered reselection, or a restart whose create was never answered | `restart_after_exit` |
| Removed, writer or create never settled | `release_after_exit` |
| First create never answered, not removed | No restart, there is no checkpoint. Remove, then `release_after_exit` |
| No intact checkpoint for the choice | No automatic restart. Remove, then release |

The `*_after_exit` calls need three proofs at once: an independent survey that the exact old
session exited, an unused successor registration on the same instance with a higher epoch,
and exclusive custody of the whole file group. Details in
[exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).

## Must not break

- A checkpoint only suggests what to rehash. Only the new writer's own verification counts as possession.
- Check the registered content on both restart paths. [Recheck planning](../../crates/ito-engine/src/checkpoint/recheck.rs)
  follows the [candidate rules for supplied metainfo and format changes](../rules/behaviour.md#restart).
- Before the recheck is sealed, resume and reselection are refused. Removal always works.
- A restart keeps task ID, files, control version and long-term intent, and starts selection versions from 1.
- `restart` returns the last source even across several deaths. A generation that never sealed adds nothing.
- An exit witness never invents a reply, a stop page, a binding or a rejection. A late reply stays isolated.
- `periodic` samples at most once per 30 seconds and binding, and defers one second for control or sharing.
- Two records are kept per execution. A named final serial is never replaced by the older record.
- Limits: 1,048,576 pieces, 128 KiB per encoded bitmap.

## Tests

- [selection/checkpoint.rs](../../tests/contracts/selection/checkpoint.rs) and its folder, [libtorrent/checkpoint.rs](../../tests/contracts/libtorrent/checkpoint.rs)
- [Legacy supply](../../tests/contracts/selection/checkpoint/metainfo.rs), [same layout with different content](../../tests/contracts/libtorrent/checkpoint/compatibility.rs)
- Crash: [checkpoint.rs](../../tests/faults/checkpoint.rs), [offline.rs](../../tests/faults/offline.rs) with `gate`, `removal`, `continued`, `inheritance`, `creation`
