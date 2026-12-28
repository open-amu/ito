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
  rolling minute and the new intent that clears it.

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

## Local checks and idle cost

On macOS arm64 at `6612876a`, `./tools/check.sh` passed both workspaces (1,433 Rust
tests). `./tools/check.sh native` passed 614 Rust tests, 18 CTest cases, the managed
example and native provenance checks. This does not cover Windows, mobile or sanitizers.

The first idle run stopped at the old zero-import check. The final capacity image used
seven certificate imports from security-framework and three from rustls-platform-verifier.
[Linkage checks](../../tools/native/apple_trust.py) now require exactly these imports from
system Security and one Apple verifier. The native bridge still cannot import Security.
The next run stopped at `Storage(Busy)` while admitting eight tasks. The benchmark now
retries the original request before the measurement. Native Clippy passed again.

At `a8884b48`, `./tools/check.sh network capacity --profile idle` passed in release mode.
[The observer](../../docs/guides/profile-measurements.md) measured 11 two-second intervals
per group. All 22 closes returned to one thread, three descriptors and zero sockets.
CPU percentages refer to one core. The idle application waits on the test pipe.
The subscriber's wait policy is checked separately by the clock tests above.

| Tasks | Threads | Descriptors | Sockets | Median CPU | Peak CPU |
|---|---:|---:|---:|---:|---:|
| 1 | 12 | 32 | 0 | 0.339% | 0.356% |
| 8 | 47 | 102 | 0 | 1.801% | 1.937% |
