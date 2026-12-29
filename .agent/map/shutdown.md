# Shutdown

## Entry

- Port: [shutdown.rs](../../crates/ito-ports/src/shutdown.rs) (`ShutdownDriver`, `ShutdownStore`), [shutdown/proof.rs](../../crates/ito-ports/src/shutdown/proof.rs)
- Runtime: [shutdown.rs](../../crates/ito-runtime/src/shutdown.rs) (`Shutdown`), [shutdown/managed.rs](../../crates/ito-runtime/src/shutdown/managed.rs) (`ManagedShutdown::new`, `with_roots`, `close`)
- Storage: [shutdown.rs](../../adapters/ito-sqlite/src/shutdown.rs), [shutdown/proofs.rs](../../adapters/ito-sqlite/src/shutdown/proofs.rs)
- Driver: [backend/shutdown.rs](../../drivers/ito-libtorrent/src/backend/shutdown.rs)

Use `ManagedShutdown` when the profile has file writers. Use `Shutdown` alone only without them,
or with proofs from an outside coordinator.

[Closing](../../crates/ito-runtime/src/shutdown/closing.rs) binds the last flush and
driver statement to the same writer. [Single-writer retirement](checkpoint-and-restart.md#retire-one-writer)
uses that same sequence while leaving profile admission open.

## Owns

Sealing admission, pausing and flushing each writer, taking every drain lease, and the clean
marker that commits last.

## Must not break

- The clean marker needs every active writer, its final checkpoint serial and a held drain lease.
- If shutdown certifies retained bindings, the [final transaction](../../adapters/ito-sqlite/src/shutdown.rs)
  also clears the database mark. The [process lifetime lock](recovery.md#process-lifetime-lock)
  can record release only after all registrations return.
- Shutdown never writes a pause command, changes a control version or releases a claim.
- An admission or send grant during the preflight returns `Busy` before anything is sealed.
- `Pending` and `TimedOut` are retried on the same coordinator. A timeout proves nothing.
- Dropping the store or the coordinator leaves the profile dirty.
- An unanswered create blocks a clean shutdown even without a binding.
- A clean marker does not skip the recheck in the next session.

## Tests

- [files/shutdown.rs](../../tests/contracts/files/shutdown.rs), `tests/contracts/selection/checkpoint/shutdown.rs`
- Crash: [shutdown.rs](../../tests/faults/shutdown.rs), [checkpoint/closing.rs](../../tests/faults/checkpoint/closing.rs)
