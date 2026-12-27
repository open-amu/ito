# File selection

## Entry

- Domain: [selection.rs](../../crates/ito-domain/src/selection.rs), [selection/confirmation.rs](../../crates/ito-domain/src/selection/confirmation.rs), [task/selection.rs](../../crates/ito-domain/src/task/selection.rs)
- Port: [files/selection.rs](../../crates/ito-ports/src/files/selection.rs), [control/selection.rs](../../crates/ito-ports/src/control/selection.rs)
- Runtime: `Files::select` in [files/selection.rs](../../crates/ito-runtime/src/files/selection.rs), then `Controls::drive_selection`
- Storage: [selection.rs](../../adapters/ito-sqlite/src/selection.rs), [control/selection.rs](../../adapters/ito-sqlite/src/control/selection.rs)
- Driver: [backend/transfer/selection.rs](../../drivers/ito-libtorrent/src/backend/transfer/selection.rs), [disk/reselection.rs](../../drivers/ito-libtorrent/src/disk/reselection.rs), [disk/routing.rs](../../drivers/ito-libtorrent/src/disk/routing.rs)

## Owns

The immutable content layout, the versioned choice of files, its physical reservations, and
the confirmation by a full priority readback from the live writer.

## Must not break

- [Queued choices](../../adapters/ito-sqlite/src/selection/preselection.rs) authenticate the stored
  content before pinning and at commit. The initial receipt and first dispatch order survive binding.
- A choice counts only after the original writer read back every priority for that exact version.
- A rejection withdraws the pending choice only. An unknown result is not a rejection.
- Changing files on a running writer needs a confirmed pause first (`PauseRequired`).
- Files chosen earlier stay reserved and protected until release.
- A new mapping drops old block coverage. Retained bytes count again only after native verification.
- Unselected neighbours of a boundary piece go into one sparse boundary file, never into a user file.
- Limits: 8,192 layout slots, padding included. A magnet has no selection until its metadata is verified.

## Tests

- [selection.rs](../../tests/contracts/selection.rs) and `tests/contracts/selection/`
- [Before dispatch](../../tests/contracts/files/preselection.rs), [kill before dispatch](../../tests/faults/managed/metainfo.rs)
- Real driver: [libtorrent/reselection.rs](../../tests/contracts/libtorrent/reselection.rs)
- Crash: [selection.rs](../../tests/faults/selection.rs), [offline/interruption.rs](../../tests/faults/offline/interruption.rs)
