# Delivery: creating a writer once

## Entry

- Port: [delivery.rs](../../crates/ito-ports/src/delivery.rs) (`CreateDriver`), [delivery/store.rs](../../crates/ito-ports/src/delivery/store.rs) (`DeliveryStore`)
- Runtime: [delivery.rs](../../crates/ito-runtime/src/delivery.rs) (`dispatch`, `dispatch_files`, `pending`, `resume_inventory`), [delivery/evidence.rs](../../crates/ito-runtime/src/delivery/evidence.rs) (`observe`, `inventory`)
- Planning: [dispatch.rs](../../crates/ito-engine/src/dispatch.rs), [reconcile.rs](../../crates/ito-engine/src/reconcile.rs)
- Domain: [task/writers.rs](../../crates/ito-domain/src/task/writers.rs) and its children
- Storage: [delivery.rs](../../adapters/ito-sqlite/src/delivery.rs), [projection/inventory.rs](../../adapters/ito-sqlite/src/projection/inventory.rs)

## Owns

The single right to call create for an attempt, correlation of driver evidence, read-only
inventories with one-use tickets, and isolation of late or contradictory writers.

## Must not break

- One attempt means one create call. A lost reply leads to `Uncertain` and an inventory.
- A new attempt needs positive proof that the earlier one did not execute.
- "Not found" during an inventory is only a proof with a valid ticket for that exact attempt.
- A late binding of a removed or superseded attempt still gets a stop obligation.
- Contradictory evidence freezes new deliveries. The first conflicting pair is immutable.
- A missing driver returns `DriverNotBuilt`. It consumes no attempt and drops no claim.
- Check the [registration](../../crates/ito-ports/src/files/store.rs) before opening files and
  [again at commit](../../adapters/ito-sqlite/src/commit.rs) before granting a writer.
- An unanswered create whose process died is retired only through
  [checkpoint-and-restart](checkpoint-and-restart.md) with an exit proof.

## Tests

- [delivery.rs](../../tests/contracts/delivery.rs), [history.rs](../../tests/contracts/history.rs), [projection.rs](../../tests/contracts/projection.rs)
- Crash: [restart.rs](../../tests/faults/restart.rs), [lost_writer.rs](../../tests/faults/lost_writer.rs), [offline/creation.rs](../../tests/faults/offline/creation.rs)
