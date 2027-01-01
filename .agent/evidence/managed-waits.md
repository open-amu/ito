# Managed call and reader checks

2026-12-30, macOS arm64, native debug, starting from `32e7705d`.
See [waiting decisions](../decisions/managed-waits.md) and the [managed profile](../map/profile.md).

- [Immediate resume](../../crates/ito-profile/src/playback/tests/transfer/recheck.rs) returned
  `Service(Planning(Domain(NotReady)))` with the worker held at a partial scan. On release after
  the refusal, the same key produced one control change on the successor, retained the claim
  and verified both pieces. Replay returned the same receipt in that version.
  The current test checks the internal receipt and repeats `resume(task, None)`, which returns
  the same control version. Reusing the prior explicit version instead triggers
  [`VersionConflict`](../../crates/ito-profile/src/client/intent.rs).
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

## Idle lifecycle

2026-12-30, macOS arm64, `513c4a45`, release, `./tools/check.sh network capacity --profile idle`
run alone. The [managed host](../../bench/network/capacity/profile.rs) submits each command
once. One creation and ten reopens per group, two seconds each without network permission.
No logical payload writes. CPU percentages refer to one core, with linearly interpolated p95.

| Tasks | Threads | Descriptors | Sockets | CPU p50 | CPU p95 | CPU peak |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 12 | 34 | 0 | 0.355% | 0.367% | 0.367% |
| 8 | 47 | 104 | 0 | 1.908% | 1.968% | 1.971% |

All 22 closes regained the initial one thread, three descriptors and zero sockets.
Every sample was below the 5% ceiling. No conclusion about throughput or other hosts.
SHA-256 of the two JSON lines in order, including their line endings:
`ff6f488f0553658a28f16e33630f1e0518b8984a4bfeffb00ab9c29169d82be8`.
