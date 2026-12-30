# Managed task status

See [host queries](../map/profile.md), [subscriptions](../map/watch.md) and
[earlier reconnect checks](managed-profile-space-and-routes.md#public-tracker-observations).

## Selection progress and routing

2026-12-29, macOS arm64. Compared with `651659d1` on the same branch.

- The [first four observations](../../crates/ito-profile/src/session/network/tests/start.rs)
  saw a network restriction on both sides of priority readback and resume. The recheck
  reported active discovery. At `d28d837c` the same steps wait for a route, discovery stays
  off and genuine host restrictions and quota refusals remain visible.
- At `666bcc2e` an independent [byte oracle](../../crates/ito-domain/src/selection/tests/completion.rs)
  covers each small selection and bitmap, shared pieces, padding, empty files and a short tail.
  At `6d7606d3` [task and event tests](../../adapters/ito-sqlite/src/checkpoint/tests/progress.rs)
  check both byte columns, including updates that would leave the completion verdict unchanged.
  [Replay](../../tests/contracts/selection/checkpoint/completion.rs) matches each snapshot,
  including two different incomplete results.
- Two [interrupted full scans](../../tests/contracts/selection/checkpoint/picker/retirement.rs)
  used to discard incomplete progress. At `f35e637a` the first expected miss preserves 5/9
  bytes. Exceeding the allowance, including across an intent edit, discards the result.
- Before `8efda39d` the [pause](../../crates/ito-profile/src/status/reason/tests/traffic.rs)
  lost a 40/100 sample. Both delivery paths keep it until it replaces the 38/100 seal.
  [Reopening](../../crates/ito-profile/src/playback/tests/completion.rs) preserves 16,384/16,384
  without a session and 0/1 while waiting for the ninth slot. The [controlled timer](../../tests/contracts/selection/checkpoint/periodic/progress.rs)
  admits 60 increasing samples without another fence, revision or event before 30 seconds.
- When a pause sealed during a task read, the earlier result fell back to 38/100.
  At `cd37b300` the read keeps 40/100. At `48d657bd` a [damaged writer](../../crates/ito-profile/src/session/network/tests/start.rs)
  withdraws its sample before draining, where the test used to see two peers.
  At `1670fe47` a [new seal](../../tests/contracts/selection/checkpoint/completion.rs)
  at 5/5 invalidates a queued 4/5 sample even without a change of writer or intent.
- At `1670fe47`, [process kills](../../tests/faults/profile/steps/completion.rs)
  left both counts unknown before the first seal and 16,391/16,391 afterwards in
  both the task and the event. An [interrupted dispatch](../../tests/faults/profile/steps/inheritance.rs)
  retained the inherited counts before selection readback.

The isolated Linux arm64 replay at `1670fe47` passed 25 unshaped WAN checks,
13 HTTPS scenarios, two LAN cases, DHT and PEX. It used no public peers.
On macOS arm64 the same revision passed both default workspaces (1,458 Rust tests)
and native checks (665 Rust tests, 18 CTest cases, the example and linkage audits).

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

- At `cd2eebfc` Linux and Windows Release reached the first poll before the new report.
  Holding publication on macOS also advanced the [reader clock](../../crates/ito-profile/src/playback/tests/completion/request.rs)
  too early. Both checks passed when they waited for live traffic at the sealed revision.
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

All seven Linux arm64 builds compiled the profile unit tests, selection contracts and native transfer contracts.
Each verified 38 migration digests and passed both workspace format checks and document validation.
At `06c3d0cb` the isolated Linux build passed 58 targeted profile tests and three process
kill tests. The unshaped WAN rerun passed 25 of 25 listed tests, with all 13 HTTPS scenarios
verified. No public network, faulting storage device or upload setting was used.

## Local checks and idle cost

On macOS arm64 at `06c3d0cb`, `./tools/check.sh` passed both workspaces (1,435 Rust
tests). `./tools/check.sh native` passed 635 Rust tests, 18 CTest cases, the managed
example and native provenance checks. This does not cover Windows, mobile or sanitizers.

The [linkage check](../../tools/native/apple_trust.py) now requires one Apple verifier and the
seven security-framework and three rustls-platform-verifier certificate imports from Security.
The bridge still imports none. If admission returns `Storage(Busy)` during the eight-task run,
the benchmark retries the original request before sampling. Native Clippy passed.

The macOS arm64 release runs used `./tools/check.sh network capacity --profile idle` in isolation.
[Each group](../../docs/guides/profile-measurements.md) waited for network permission on creation
and ten reopens, two seconds each. Every close returned to one thread, three descriptors and zero sockets.
The table shows `06c3d0cb` with CPU as a percentage of one core. The app waited on a pipe.

| Tasks | Threads | Descriptors | Sockets | Median CPU | Peak CPU |
|---|---:|---:|---:|---:|---:|
| 1 | 12 | 32 | 0 | 0.342% | 0.371% |
| 8 | 47 | 102 | 0 | 1.797% | 2.015% |

With the dedicated backup connection at `69571d74` (rebased as `b8f05f00`), the process used 34 descriptors
with one session and 104 with eight. A repeat at `8fe076a1` on 2026-12-30 confirmed both counts.
For each profile, `lsof` showed nine descriptors across the main database (3), WAL (3), shared memory (1) and locks (2).

## Unreadable pieces and refused uploads

The [read failure checks](managed-profile-read-failures.md) cover local and injected errors,
the retry limit, displaced files and roots, and a refused upload to an encrypted peer.
