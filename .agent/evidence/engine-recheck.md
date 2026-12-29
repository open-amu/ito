# Rechecking a reopened managed profile

## Method

Local diagnostics, 2026-12-29, Apple M5 Pro, macOS 27.3.1 arm64, internal APFS SSD,
Rust 1.99.1, libtorrent 2.0.16. A is `26adb7e0`, B is `af4909e6` (final code).
Both release builds used the same locked dependencies and bridge. Only waiter docs differed in the native crate.
Warm cache, no network, concurrent builds, other suites, cache purge or device-wide measurement.

A temporary caller of the public profile API was compiled in each source archive with
`cargo build --release --locked --offline --target aarch64-apple-darwin -p ito-profile --features native --example recheck_measure`.
The local runner used `python3 -B run.py empty 8g mixed eight single six sparse pause remove close`.
After `Storage(Busy)` during setup, both callers passed a small comparison with bounded same-request retries.
Run each case A B B A with a fresh profile per sample.

1. In A create one task per input, select the sole file, wait for the empty seal and close cleanly.
   Use trackerless v1 metainfo with a single file named `a`, 256 KiB pieces of ASCII A and
   a short final piece where needed. Fill each original file only to the stated length after close.
   For sparse, hash zeros instead and extend the file without writing. Sync files, reread and
   compare SHA-1 for every initialized piece. Derive the expected bitmap independently.
2. At a pipe barrier before `ManagedProfile::open`, start the parent timer and sample
   [process counters](../../bench/baseline/rusage.py). The child opens and authorizes a client.
   Poll the task views at 10 ms intervals until each task has a confirmed running writer,
   expected durable progress and Idle or NetworkConfirmation. Hold the child open for verification.
3. The primary endpoint is the parent's first read-only SQLite observation of a fresh active
   generation 2 serial 1 seal for every task, sampled every 5 ms. Compare each entire bitmap,
   piece count and read health. CPU sums user and system time for all child threads through this
   endpoint. Logical writes include database activity. Exclude setup, the parent and shutdown.
   Separately sample whole-process CPU with wait4, including shutdown.
4. Report median / nearest-rank p95 (maximum of two), paired B/A median and observed range.
   Two pairs cannot establish a population tail or a confidence interval.

## Open to fresh seal

Both 8 GiB empty B runs met the one-second target. See [concurrent CPU](#concurrent-cpu) for the cost with full files.

| Selected size and contents | A seconds | B seconds | B/A time [range] | Visible seconds A → B |
|---|---:|---:|---:|---:|
| 8,900,000,000 B empty | 21.008/21.137 | 0.109/0.113 | 0.0052 [0.0050–0.0053] | 21.032/21.160 → 0.129/0.135 |
| 8 GiB empty | 20.077/20.086 | 0.103/0.105 | 0.0051 [0.0051–0.0052] | 20.095/20.107 → 0.127/0.128 |
| 1 GiB mixed | 5.546/5.627 | 0.670/0.672 | 0.1209 [0.1187–0.1230] | 5.566/5.650 → 0.691/0.694 |
| 256 MiB full | 2.163/2.175 | 0.368/0.369 | 0.1701 [0.1685–0.1716] | 2.187/2.202 → 0.392/0.395 |
| 6 × 256 MiB full | 1.920/1.923 | 0.785/0.794 | 0.4090 [0.4049–0.4130] | 1.941/1.943 → 0.807/0.811 |
| 8 × 256 MiB full | 1.992/1.992 | 0.992/1.044 | 0.4983 [0.4723–0.5244] | 2.013/2.015 → 1.012/1.059 |
| 256 MiB sparse zeros | 2.165/2.182 | 0.369/0.371 | 0.1706 [0.1698–0.1713] | 2.186/2.211 → 0.391/0.394 |

The mixed file had 512 MiB present. Replace the first A with B in pieces 5, 700 and 2047
(zero-based). Both arms verified exactly 2,045 of 4,096 pieces. SHA-256 of that bitmap starts
with `95eb1b7f3dd24f12`. All full and sparse files verified 1,024 pieces per task, empty files
zero. Every seal matched the independent mask. The earlier 28.5 s baseline came from a different run. Only the matched samples here enter the ratios.

| Case | CPU s per selected GiB A → B | B/A CPU [range] | Logical writes MiB per group A → B |
|---|---:|---:|---:|
| 8.9 GB | 2.5461/2.5620 → 0.0098/0.0100 | 0.0039 [0.0038–0.0039] | 0.873/0.885 → 0.881/0.916 |
| 8 GiB | 2.5212/2.5225 → 0.0100/0.0100 | 0.0040 [0.0040–0.0040] | 0.887/0.897 → 0.914/0.920 |
| Mixed | 3.6047/3.7887 → 0.7083/0.7084 | 0.1970 [0.1870–0.2071] | 512.795/512.799 → 0.817/0.842 |
| Single | 4.6744/4.7469 → 1.5014/1.5022 | 0.3213 [0.3161–0.3264] | 256.864/256.873 → 0.887/0.928 |
| Six | 2.3591/2.3746 → 2.9555/2.9863 | 1.2528 [1.2481–1.2576] | 1538.627/1538.655 → 2.742/2.913 |
| Eight | 2.4281/2.4304 → 3.5787/3.7144 | 1.4738 [1.4193–1.5283] | 2051.866/2051.953 → 3.855/3.890 |
| Sparse | 4.6523/4.8175 → 1.5027/1.5038 | 0.3234 [0.3122–0.3346] | 256.901/256.948 → 0.905/0.905 |

Every populated file changed mtime on A in the completed scans. All B mtimes stayed
unchanged. Sparse allocation increased by 256 MiB on A and zero on B.

## Concurrent CPU

Both builds showed all six or eight tasks Checking in one polling pass in each run.
The extra CPU remains at matched task counts and equal verified bytes, even including shutdown.

| Full files | CPU s/task A → B | User median A → B | System median A → B | Whole-process median A → B |
|---|---:|---:|---:|---:|
| One | 1.1686/1.1867 → 0.3754/0.3756 | 0.6994 → 0.2115 | 0.4692 → 0.1639 | 1.1892 → 0.3895 |
| Six | 0.5898/0.5937 → 0.7389/0.7466 | 0.2931 → 0.2169 | 0.2966 → 0.5220 | 0.6010 → 0.7489 |
| Eight | 0.6070/0.6076 → 0.8947/0.9286 | 0.2905 → 0.2307 | 0.3165 → 0.6640 | 0.6188 → 0.9048 |

At eight, +0.348 s in the kernel outweighs a 0.060 s user-time saving per task. Removing the delay
increases overlap. View polls fell from 1,244 to 638 per group while average core use rose from 2.4 to 7.2.
The local [disk waiter](../../drivers/ito-libtorrent/src/backend/transfer/checkpoint/restart.rs)
and [background watcher](../../drivers/ito-libtorrent/src/backend/signal.rs) both see native publications.

Two local variants isolated these costs in separate full-file comparisons. Run B C C B
and B D D B with the same caller and eight active checks. Every piece verified. Payload mtimes
stayed unchanged and logical writes through the seal stayed under 4 MiB per group.
- C bypassed `Watch::start` only, leaving the owner waiter. At 128 MiB/task, median
  system CPU fell from 0.343 to 0.302 s/task (paired ratios 0.877–0.886).
  The watcher is needed for progress outside owner calls. C is unsuitable for transfers.
- D added 1 ms after each hash settled in `poll_hash`. At 96 MiB/task, system CPU
  fell from 0.258 to 0.149 s/task (0.567–0.593), while wall time rose from 0.492 to
  0.976 s. Pacing and watcher work both affect kernel cost under concurrency. These
  effects can overlap and the probes cannot attribute time to individual kernel calls.

## Interrupting an active check

One 8 GiB task with the first 64 MiB present. Poll every 250 µs until positive incomplete
Checking with the writer paused. Submit a previously issued request and poll at 100 µs
intervals for the new intent version. A had settled one piece, B 35–36, when observed.
No generation 2 or later seal existed at the result.

| Outcome in ms | A receipt | B receipt | A effect | B effect |
|---|---:|---:|---:|---:|
| Pause, Paused + Idle | 0.322/0.329 | 0.410/0.416 | 0.615/0.638 | 101.397/111.223 |
| Remove, claims released | 0.338/0.341 | 0.414/0.421 | 6.504/6.559 | 15.695/15.902 |
| Close to Clean | — | — | 104.691/104.927 | 112.442/115.407 |

A was still bound at Idle in generation 2. B drained the picker and reached Ready with generation 3
and zero bindings in 91.588 and 111.240 ms (median 101.414 ms). Closure can exceed one turn.

## Correctness checks

Both `./tools/check.sh` and `./tools/check.sh native` passed on this Mac. The former includes
a platform skip for the Windows protected-directory test. The latter ran 18 C++ contracts,
178 driver unit tests, 153 profile unit tests and 200 local and 38 peer contracts among its checks.

- [Run and retry](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/restart/runs.rs)
  checks four lengths, one audit, no read or write and no advance on failure.
  [Refusal after progress](../../tests/contracts/selection/checkpoint/picker/pages.rs)
  counts a settled prefix only once. [Kill after an empty seal](../../tests/faults/profile/steps/completion.rs)
  preserves later content at both boundaries.
- The [write counter](../../drivers/ito-libtorrent/src/disk/tests/checkpoint.rs) covers both
  selected files and boundary data. The hash reads the pins again. A separate native test counts
  one flush even when no content was written.
- Removed one guard at a time in local builds. Each corresponding [exit test](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/restart/exits.rs)
  failed, then all passed with the guards restored. The cases cover an unpolled rejection,
  transfer start via the shared ingress, resume, direct reselection, layout exchange and
  retirement before releasing the pins. The successful poll also restores ordinary writes.
- [Profile interruptions](../../crates/ito-profile/src/playback/tests/transfer/recheck.rs)
  use a gate after the first of two valid pieces. They cover root recovery, pausing while
  displaced then removing, pause and redispatch, removal and clean close without a partial seal.

## Write budget and raw digests

40 GiB budget. Charge 25.75 GiB of fixture data including sparse lengths, 9.127 GiB of
measured child logical writes through close and under 0.2 GiB of smoke fixtures and retries.
The following SHA-256 digests cover all measured JSON lines in execution order.
- A/B (40) `1188d62259af6470154e741110a3906a6f5a03f201a83a5b75a8e352e3ef0e5e`
- B/C (4) `dc0de29dc437c087e594fd65d833b605ad995b6f60aa1d0d37a11bab435b2e59`
- B/D (4) `500d3033059f251c782f6ef1517303f0864d503860da1c00629db864bdda9658`

## Limits

- The paired runs exclude Windows, Linux, cold cache, mechanical disks, mobile, 4 MiB pieces,
  ten-task groups and network transfers. One file operation can exceed the 10 ms budget.
- Each missing run audits all selected files. Cost grows roughly with runs × selected files.
  A separate review probe on macOS arm64, warm cache, offline, ran each release build once on 2026-12-29.
  With alternate files present among 250 × 256 KiB files and 64 KiB pieces, `f8ea3d85` took 20.64 s and
  `27cad6cd` took 2.59 s. Both sealed the same 500 of 1,000 pieces. About 93% of the new driver's thread samples were in `check_pins`.
- Linux writeback failure is an accepted, untested risk. This hypothesis has not been reproduced.
  If a prior process already observed the writeback error, clean cached pages might remain readable but absent
  on disk. The old scan rewrote them. A flush alone might then succeed and seal bytes lost on power failure.
  The next writer hashes again before delivery and can download missing pieces again.
