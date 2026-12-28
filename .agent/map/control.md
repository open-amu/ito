# Control: pause, resume, stop and selection on one writer

## Entry

- Port: [control.rs](../../crates/ito-ports/src/control.rs) (`ControlDriver`), [control/store.rs](../../crates/ito-ports/src/control/store.rs), [control/selection.rs](../../crates/ito-ports/src/control/selection.rs)
- Runtime: [control.rs](../../crates/ito-runtime/src/control.rs) (`drive`, `observe`, `retry_inspection`), [control/selection.rs](../../crates/ito-runtime/src/control/selection.rs) (`drive_selection`)
- Planning: [control.rs](../../crates/ito-engine/src/control.rs)
- Storage: [control.rs](../../adapters/ito-sqlite/src/control.rs), paged stops in [control/children.rs](../../adapters/ito-sqlite/src/control/children.rs)
- Driver: [backend/control.rs](../../drivers/ito-libtorrent/src/backend/control.rs)

## Owns

At most one outstanding action per binding, its durable identity, correlation of replies,
and the sealed, paged list of children that a stop has to close.

## Must not break

- `drive` makes at most one driver call. After an uncertain result only `inspect` is allowed.
- Only `Controls::drive` sends pause, resume or stop. `drive_selection` sends selections with pinned files.
- A stop may supersede an unresolved selection, but never overtakes the sender that still transfers file handles.
  The [owner](../../drivers/ito-libtorrent/src/backend/control/stop.rs) keeps the unused
  candidate until writer closure and a separate audit. [Backoff](../../drivers/ito-libtorrent/src/backend/audit.rs)
  applies to file work alone. Never count an uninstalled group as a writer lifetime.
- During verification of the installed choice, a [denied data ticket](../../drivers/ito-libtorrent/src/backend/transfer/tickets.rs)
  leaves [selection](selection.md) unresolved. If the [lease audit must wait](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/retry.rs)
  after that denial, only a new stop can sync the installed pins and prove
  closure under the original lease. An uncertain sync stays final.
  Disconnect still reports the failure.
- A stop page belongs to one sealed set. Total and slots never change. Never synthesize a closure.
- A late reply resolves its own action only. Conflicting replies are archived once.
- `StopReportTooLarge` and `RetryInspection` keep the original action key.

## Tests

- [control.rs](../../tests/contracts/control.rs) and `tests/contracts/control/`
- [Late candidate closure](../../drivers/ito-libtorrent/src/backend/control/stop/tests.rs),
  [interrupted verification](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests.rs),
  [stop before and after root return](../../tests/contracts/libtorrent/control/outage.rs)
- Real driver: [libtorrent/control.rs](../../tests/contracts/libtorrent/control.rs), [libtorrent/stop.rs](../../tests/contracts/libtorrent/stop.rs)
- Crash: [restart/stop.rs](../../tests/faults/restart/stop.rs), [restart/stop_pages.rs](../../tests/faults/restart/stop_pages.rs)
