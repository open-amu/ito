# Shutdown

## Entry

- [`ManagedProfile::shutdown`](../../crates/ito-profile/src/profile/shutdown.rs) owns the wait for the coordinator's final result.
- Port: [shutdown.rs](../../crates/ito-ports/src/shutdown.rs) (`ShutdownDriver`, `ShutdownStore`), [shutdown/proof.rs](../../crates/ito-ports/src/shutdown/proof.rs)
- Runtime: [shutdown.rs](../../crates/ito-runtime/src/shutdown.rs) (`Shutdown`), [shutdown/managed.rs](../../crates/ito-runtime/src/shutdown/managed.rs) (`ManagedShutdown::new`, `with_roots`, `close`)
- Storage: [shutdown.rs](../../adapters/ito-sqlite/src/shutdown.rs), [shutdown/proofs.rs](../../adapters/ito-sqlite/src/shutdown/proofs.rs)
- Driver: [backend/shutdown.rs](../../drivers/ito-libtorrent/src/backend/shutdown.rs)

Use `ManagedShutdown` when the profile has file writers. Use `Shutdown` alone only without them,
or with proofs from an outside coordinator.

[Closing](../../crates/ito-runtime/src/shutdown/closing.rs) binds the last flush and
driver statement to the same writer. [Single-writer retirement](checkpoint-and-restart.md#retire-one-writer)
uses that same sequence while leaving profile admission open.

## Concurrent callers

[`Shared::stop`](../../crates/ito-profile/src/shared.rs) stops admission once, interrupts
announcements and [playback](playback.md), then wakes [subscriptions](watch.md). The
[coordinator](../../crates/ito-profile/src/coordinator.rs) joins the workers before
[certifying shutdown](../../crates/ito-profile/src/coordinator/finish.rs).

One caller takes the result receiver and join handle from [`CoordinatorState`](../../crates/ito-profile/src/profile.rs)
and leaves `Waiting` behind. It releases the mutex before receiving or joining. Other
callers wait on a condition variable with their own remaining time. A receiver timeout
returns both handles to `Running`. The final join publishes `Joined` with the same result
for all callers. Both transitions wake the waiters. Dropping the last profile owner
before joining signals abandonment.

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

- [Concurrent retirements](../../crates/ito-profile/src/session/retirement/tests.rs)
  keep eight claims through two caller timeouts and check one successor each after reopen.
  Returning the [file workspace](scheduler.md) only changes when a worker tries again.
- [Overlapping shutdown calls](../../crates/ito-profile/src/profile/tests.rs) hold certification
  until a short wait times out, then check the longer wait and a retry.
- [Reopening with live handles](../../tests/contracts/libtorrent/profile/reader.rs) checks
  `Clean`, rejection of old client, stream and reader calls, and release of the original root.
- [files/shutdown.rs](../../tests/contracts/files/shutdown.rs), `tests/contracts/selection/checkpoint/shutdown.rs`
- Crash: [shutdown.rs](../../tests/faults/shutdown.rs), [checkpoint/closing.rs](../../tests/faults/checkpoint/closing.rs)
