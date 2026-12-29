# Managed task status

2026-12-28. The [host](../map/profile.md) reads one task, and a
[subscription](../map/watch.md) delivers both durable events and current observations.
For the earlier public and isolated reconnect results see
[tracker observations](managed-profile-space-and-routes.md#public-tracker-observations).

## Recovery and visibility

- [Version 14](../../adapters/ito-sqlite/src/open/tests/upgrades/v14.rs) opens at 15 with
  unknown completion until a new seal. An interrupted upgrade preserves the backup.
  [Forged inherited results](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/completion.rs)
  passed the original guard in five cases after pruning. At `4005aa3f` they fail, while
  refused changes and repeated retirement during an uncontradicted recheck still work.
- [Process kills](../../tests/faults/profile/steps/completion.rs) on both sides of a seal
  preserve only the committed result. Reopening a changed file for playback invalidates
  the old claim of completion.
- [Nine completed tasks](../../crates/ito-profile/src/playback/tests/completion.rs)
  kept their execution and revision, including the task with a withheld file lease.
  The unfinished tenth task started without waiting for them.
- The [readback regression](../../crates/ito-profile/src/playback/tests/completion/readback.rs)
  timed out after 45 seconds on `d27f651d`. A damaged piece now leads to a new writer,
  a recheck and a successful repair. Repeated damage stops the automatic retries.
  The [clock tests](../../crates/ito-profile/src/coordinator/parking/tests.rs) cover the
  healthy interval and the new intent that clears a suspended task.

## Delivery

- [Managed subscribers](../../crates/ito-profile/src/playback/tests/completion/subscription.rs)
  can replay an unacknowledged seal, consume statuses alone and regain access only with
  a fresh grant. [Runtime contracts](../../tests/contracts/watch/access.rs) revoke the
  grant or prune history between polling and delivery. Both originally returned stale
  batches. The corrected stream closes at the saved cursor.
- The [controlled clock](../../crates/ito-profile/src/subscription/delivery/tests.rs)
  covers independent subscribers, 65 tasks, replacement, 249 and 250 ms and the ordinary
  idle wait. The [B03](../../bench/network/control/watch.rs) release smoke runs on macOS
  arm64 each offered 200 changes and 1,000 progress updates. Retained history delivered
  64 current keys and replayed every change. Trimmed history required one rebuild.
  These short diagnostics do not measure the full 60-second scenario.
- Linux arm64, isolated Btrfs container without external connectivity, source at
  `4005aa3f`. `./tools/check.sh network wan --unshaped` verified all 25 cases including
  13 HTTPS checks. A [managed download](../../tests/contracts/libtorrent_peer/wan/managed/subscription.rs)
  showed zero offline speed, then positive download speed and all wanted bytes through
  the same subscription. No shaped link was measured.

## Review regressions

2026-12-28, compared with `2e4fe9b5`. The following failures were reproduced before the fixes.

- At 30 seconds per cycle, the third failure still scheduled a retry. At `041ebb43`
  [30, 60 and 600 second cycles](../../crates/ito-profile/src/coordinator/parking/tests.rs)
  all wait one second, then two, then stop. A fresh writer needs a full minute of
  uninterrupted complete samples to earn new retries. A [late heartbeat](../../crates/ito-profile/src/coordinator/slots/tests.rs)
  cannot shorten a delay. With eight slots occupied, a last reader closing on bad
  bytes before the next observation used to start another scan. The final seal now
  counts the failure and the ninth task runs.
- In the [600-second recheck](../../crates/ito-profile/src/playback/tests/completion/request.rs)
  an open returned `StalePlan`. With a waiting ninth task the request was already gone
  29 seconds after resume. At `d952dc29` the retry returns `Busy`, opening at 29 seconds
  delivers the original bytes, and an abandoned request yields at 30. The clock is
  controlled. The writer, file, reader and competing sessions are real.
- At `ac0d7d17` a [pause or close](../../crates/ito-profile/src/playback/tests/completion/handoff.rs)
  and a [separate process kill](../../tests/faults/profile/steps/inheritance.rs) after dispatch
  but before priority readback preserve the original seal. Previously the result became
  unknown. An explicit replacement, a refused default or a contradicted recheck
  prevents inheritance. The guard changed in unreleased version 15 only.
- At `074c3fc8`, [both delivery paths](../../crates/ito-profile/src/status/reason/tests/traffic.rs)
  retain totals but clear speeds and peers on missing files and full disks. A delayed
  sample keeps its rates at 2,999 ms and loses them at 3,000 ms. A later tracker
  publication does not refresh it.
- A [panicked worker](../../crates/ito-profile/src/coordinator/slots/tests.rs) or
  [queued pause](../../crates/ito-profile/src/coordinator/tests/selection.rs) previously
  left an existing subscriber without a terminal update. At `54e3e715` and `f5018abc`
  the current intent receives `Blocked(Worker)` or `Idle` without advancing the cursor
  for a status. At `9a41690c` [a rejected creation](../../crates/ito-profile/src/status/reason/tests.rs)
  settles a pause immediately. Dispatch and uncertain delivery still require settlement.

All seven fixes built in sequence on Linux arm64. Each step compiled the managed profile
unit tests, the selection contracts and the native transfer contracts, and checked the 38
migration digests. Each passed both workspace format checks and document validation.
At `06c3d0cb` the isolated Linux build passed 58 targeted profile tests and three process
kill tests. The unshaped WAN rerun passed 25 of 25 listed tests, with all 13 HTTPS scenarios
verified. No public network, faulting storage device or upload setting was used.

## Local checks and idle cost

On macOS arm64 at `06c3d0cb`, `./tools/check.sh` passed both workspaces (1,435 Rust
tests). `./tools/check.sh native` passed 635 Rust tests, 18 CTest cases, the managed
example and native provenance checks. This does not cover Windows, mobile or sanitizers.

The first idle run stopped at the old zero-import check. The final capacity image used
seven certificate imports from security-framework and three from rustls-platform-verifier.
[Linkage checks](../../tools/native/apple_trust.py) now require exactly these imports from
system Security and one Apple verifier. The native bridge still cannot import Security.
The next run stopped at `Storage(Busy)` while admitting eight tasks. The benchmark now
retries the original request before the measurement. Native Clippy passed again.

At `06c3d0cb`, `./tools/check.sh network capacity --profile idle` passed in release mode.
[The observer](../../docs/guides/profile-measurements.md) measured 11 two-second intervals
per group. All 22 closes returned to one thread, three descriptors and zero sockets.
CPU percentages refer to one core. The idle application waits on the test pipe.
The subscriber's wait policy is checked separately by the clock tests above.

| Tasks | Threads | Descriptors | Sockets | Median CPU | Peak CPU |
|---|---:|---:|---:|---:|---:|
| 1 | 12 | 32 | 0 | 0.342% | 0.371% |
| 8 | 47 | 102 | 0 | 1.797% | 2.015% |

## Unreadable pieces and refused uploads

2026-12-28. The starting point was `56adbc73`. The checks used local files, synthetic
pieces and isolated peers. No physical disk was damaged or disconnected.

- A [reader open](../../crates/ito-profile/src/coordinator/slots/tests/reader.rs)
  returned `Some(Storage(Busy))` after the third damaged handoff, with missing or refused
  metainfo and after worker loss. The same error occurred after rejected dispatch or when
  exit proof was unavailable. At `9e1132bb` these opens return `Some(Storage(StalePlan))`
  without adding demand. Timed retries, long checks and a late heartbeat still allow waiting.
- The [short read](../../crates/ito-profile/src/playback/tests/completion/readback/unreadable.rs)
  preserved the original file identity and the caller's buffer. The third handoff formerly
  started another writer and reported `Blocked(NetworkConfirmation)`. At `cdcc8891` it
  reports `Blocked(Damaged)`, retains the claim without a writer and resumes on new intent.
  [Native hash tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary/unreadable.rs)
  also cover a returning volume, a displaced member during the probe and shutdown before observation.
- In a separate Linux arm64 build the positional read adapter returned `EIO` on every read
  of the 16 KiB payload. Each submission supplied the correct piece without a playback reader.
  The original code started a fourth writer. With the production code at `21aa7cfa`, the
  first two replacements took 1.10 s and 2.11 s including handoff. The third handoff
  stopped without a writer. The [clock tests](../../crates/ito-profile/src/coordinator/parking/tests.rs)
  check the delay independently of scheduling.
- An [encrypted peer](../../tests/contracts/libtorrent_peer/swarm/damage.rs) received no
  bytes after a refusal but `upload_fault` was true. The native contract failed with
  `refused upload diagnosed corruption`. At `21aa7cfa`, an extra hard link, a moved
  payload and a moved root each revoke the grant without losing possession or changing
  the task. Restoring the original requires a new grant. Persistent short reads and
  changed bytes still require verification. The managed client has no upload setting.
- The first failing Linux probe also ended with signal 11 after its assertion failed.
  Explicit close before asserting reproduced the fourth writer without the signal.
  Three runs at `21aa7cfa` dropped the host directly after the third failure and exited
  normally. They do not establish the cause of the earlier signal.

Both workspaces passed formatting, document checks and migration digests on each commit.
Each batch compiled the native contracts and passed the focused tests on Linux arm64.
On macOS arm64 the default suite passed 1,436 Rust tests. The native run passed 652
Rust tests and 18 CTest cases. The driver rerun passed 167 tests including the added
[probe buffer test](../../drivers/ito-libtorrent/src/disk/tests/transfers.rs).
Isolated unshaped Linux networking verified 25 tests and 13 HTTPS scenarios.
The Linux arm64 AddressSanitizer run passed 683 Rust tests and 18 CTest cases.
Both native runs used the same production sources, before the standalone probe test was added.
