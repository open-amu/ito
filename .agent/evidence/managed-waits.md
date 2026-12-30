# Managed call and reader checks

2026-12-30, macOS arm64, native debug, starting from `32e7705d`.
See [waiting decisions](../decisions/managed-waits.md) and the [managed profile](../map/profile.md).

- [Immediate resume](../../crates/ito-profile/src/playback/tests/transfer/recheck.rs) returned
  `Service(Planning(Domain(NotReady)))` with the worker held at a partial scan. On release after
  the refusal, the same key now produces one control change on the successor, retains the claim
  and verifies both pieces. Replaying it returns the same receipt.
- [Shutdown after admission](../../crates/ito-profile/src/profile/tests.rs) returned `Storage(Closed)`
  to an already admitted request. [The other entries](../../crates/ito-profile/src/profile/tests/admission.rs)
  check shutdown, revoked access, a removed task, invalid input and a zero budget.
  [Injected replies](../../crates/ito-profile/src/shared/waiting/tests.rs) distinguish an unknown outcome
  and a committed result from a definitive refusal during shutdown.
- [Subscription admission](../../crates/ito-profile/src/subscription/tests/admission.rs) saw the same
  closure for snapshot, partition and subscription. Releasing a snapshot slot after refusal used to
  leave the caller with `Busy`. An [interrupted poll](../../crates/ito-profile/src/subscription/tests.rs)
  kept returning `Busy`. A shared stream [lost a queued batch](../../tests/contracts/watch/wake.rs)
  on a busy validation. The checks cover cursor continuity and the released sixteenth slot.
- [Immediate reads](../../crates/ito-profile/src/playback/tests/waiting.rs) returned `Busy` behind
  a timed-out request. [Expiry before copy](../../crates/ito-profile/src/playback/tests/completion/expiry.rs)
  exposed `StalePlan` with a sibling. The same controlled expiry runs with and without a sibling.
  [The lease clock](../../crates/ito-runtime/src/playback/lease.rs) covers repeated renewal beyond
  thirty seconds and refusal at the exact deadline. [Detached delivery](../../tests/contracts/selection/windows/owned.rs)
  checks renewal and the transfer of the original reservation.
  Shutdown after a reply used to copy one byte and report `Ready`. The same check now
  returns `Closed` without touching the caller's buffer. Periodic review used to lose the
  group on `Busy`. A cancelled reacquisition used to leave a parked task asking for a slot.

These checks concern ordering and resource ownership. They do not measure playback speed.
