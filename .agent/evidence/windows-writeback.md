# Windows early flush strategies

On the [Windows candidate](windows-host.md#environment) both early flush strategies reduced the long
checkpoint waits. Neither kept owner stalls within the [preselected limits](../../docs/guides/performance-testing.md#windows-提前刷盘对照).
Keep the current Windows writer. The [engine traces](windows-checkpoints.md) show why
this still matters for playback.

## Test

2026-12-26 UTC, `2af7310`, non-elevated x64 Windows on AC, local NTFS, VS 2022 Release,
Rust 1.99.1 and uv Python 3.13.18. No cache purge, concurrent build or other benchmark.
`python -X utf8 -B tools/check.py windows-writeback --run` ran two rounds in opposite order.
The first preflight found a busy disk and stopped before starting any arm. Two subsequent
idle checks passed. AC was checked at both ends of every arm.

The [worker](../../bench/file_io/stall.rs) has no network, selection, hash or permission code on the
timed path. Every write appends at EOF. This excludes scattered writes in picker order.
One thread extends a fresh file with 16 KiB positioned writes at the stated cap for
70 s. Every 50 ms it reads and checks 1 MiB cycling through the first 16 MiB. It serves missed
deadlines and limits subsequent write catch-up to 2 ms. Actual rate is bytes written divided
by 70 s. All bytes were checked again through EOF after the final flush and close.

- A flushes only at checkpoints and completion.
- B sends one request per 128 MiB to a [single helper](../../bench/file_io/stall/flush.rs) with its own
  writable open. It drains any outstanding request before the owner's own sync.
- C performs those early syncs on the writer. The write that crosses the threshold includes
  the whole sync. All arms retain both explicit owner flushes. The trigger specifies accumulated
  bytes, not the range flushed.

## Results in run order

Times in ms except recovery in seconds. Checkpoint 1 was due at 30 s and checkpoint 2 at
30 s after its return. Final sync is separate. Early shows p50 / p95 / maximum. Recovery ends
at the earlier of the last successful read and write in the window, measured from checkpoint 2's
return. The [supervisor](../../bench/file_io/stalls.py) required at least 5 s with both kinds of progress.

| Run | Arm | Cap MiB/s | MiB/s | Checkpoints | Final | Early | Recovery s |
|---|---|---:|---:|---:|---:|---:|---:|
| 1 | A | 50 | 49.36 | 355.28 / 367.67 | 192.83 | — | 9.23 |
| 2 | B | 50 | 49.81 | 39.07 / 32.83 | 23.66 | 63.69 / 74.97 / 75.97 | 9.88 |
| 3 | C | 50 | 48.82 | 36.83 / 53.12 | 43.55 | 63.34 / 70.87 / 72.84 | 9.86 |
| 4 | C | 150 | 139.87 | 53.84 / 36.32 | 33.80 | 62.54 / 70.69 / 73.42 | 9.86 |
| 5 | B | 150 | 146.40 | 22.31 / 30.98 | 8.31 | 63.52 / 72.54 / 113.43 | 9.90 |
| 6 | A | 150 | 146.37 | 721.74 / 716.85 | 444.42 | — | 8.51 |
| 7 | A | 150 | 146.51 | 675.22 / 643.96 | 444.11 | — | 8.63 |
| 8 | B | 150 | 146.74 | 15.61 / 48.90 | 14.81 | 58.83 / 70.17 / 111.39 | 9.89 |
| 9 | C | 150 | 140.34 | 56.95 / 53.14 | 41.01 | 59.56 / 67.58 / 110.51 | 9.84 |
| 10 | C | 50 | 48.95 | 25.26 / 52.53 | 42.64 | 56.74 / 67.53 / 69.57 | 9.87 |
| 11 | B | 50 | 49.95 | 43.74 / 26.60 | 21.63 | 57.24 / 64.13 / 64.98 | 9.88 |
| 12 | A | 50 | 49.41 | 400.74 / 379.58 | 193.41 | — | 9.15 |

Waits span deadline to completion, p50 / p95 / maximum. Service spans the actual operation,
p95 / maximum. CPU seconds per GiB written and process write bytes include verification,
startup and reporting. Process counters include pipes and do not measure device writes.

| Run | Read wait | Write wait | Read service | Write service | CPU s/GiB | Process write bytes |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 0.50 / 0.78 / 356.04 | 0.28 / 0.53 / 369.73 | 0.36 / 1.02 | 0.05 / 13.18 | 1.53 | 3,623,100,195 |
| 2 | 0.50 / 0.77 / 39.98 | 0.28 / 0.53 / 39.78 | 0.36 / 0.56 | 0.04 / 11.28 | 1.76 | 3,656,098,320 |
| 3 | 0.50 / 0.81 / 62.44 | 0.29 / 0.55 / 73.53 | 0.37 / 0.58 | 0.06 / 72.87 | 2.06 | 3,583,533,556 |
| 4 | 0.50 / 17.00 / 65.71 | 0.29 / 0.55 / 74.29 | 0.38 / 0.58 | 0.04 / 73.43 | 1.38 | 10,266,650,460 |
| 5 | 0.45 / 0.88 / 62.69 | 0.29 / 0.55 / 64.70 | 0.37 / 62.51 | 0.05 / 63.70 | 1.65 | 10,746,177,486 |
| 6 | 0.47 / 0.79 / 722.19 | 0.29 / 0.55 / 724.60 | 0.37 / 0.52 | 0.04 / 50.03 | 1.19 | 10,743,815,973 |
| 7 | 0.42 / 0.81 / 675.44 | 0.28 / 0.53 / 677.21 | 0.33 / 0.63 | 0.04 / 53.51 | 1.34 | 10,754,187,045 |
| 8 | 0.45 / 0.79 / 49.41 | 0.28 / 0.53 / 62.28 | 0.36 / 3.70 | 0.03 / 61.63 | 1.22 | 10,770,556,878 |
| 9 | 0.48 / 13.99 / 95.37 | 0.28 / 0.53 / 110.89 | 0.35 / 0.54 | 0.04 / 110.51 | 1.27 | 10,301,204,317 |
| 10 | 0.48 / 0.80 / 64.09 | 0.28 / 0.52 / 70.23 | 0.35 / 0.54 | 0.04 / 69.59 | 1.56 | 3,592,937,972 |
| 11 | 0.48 / 0.76 / 44.22 | 0.28 / 0.53 / 44.64 | 0.36 / 0.62 | 0.05 / 4.94 | 1.88 | 3,666,321,934 |
| 12 | 0.47 / 0.79 / 401.07 | 0.28 / 0.52 / 404.15 | 0.35 / 0.46 | 0.04 / 22.58 | 1.61 | 3,626,999,586 |

## Decision

- B required read and write waits at most 50 ms and both checkpoints below 50 ms on every run.
  At 50 MiB/s B passed both rounds. Maximum waits were 39.98 and 44.64 ms and maximum
  checkpoints were 39.07 and 43.74 ms. At 150 MiB/s the longest write waits in runs 5 and 8 were 64.70 and 62.28 ms. Both intervals
  overlapped an early flush throughout. Those writes themselves took 22 and 18 µs after waiting.
  Different writes took 63.70 and 61.63 ms in service. A also had writes of 50.03 and 53.51 ms
  outside its own flushes at this cap. The absolute cutoff alone cannot isolate helper cost or
  identify a specific NTFS lock.
- C required all stalls below 100 ms and less than 5% rate loss relative to A at the same cap
  in the same round. In run 9 the early sync starting 9.985 s into the run took 110.51 ms.
  A subsequent write waited 110.89 ms including 28 µs in service. Rate losses at 50 and 150 MiB/s were
  1.09% and 4.44% in round one, then 0.94% and 4.21% in round two.
- No threshold or run was discarded. These short local runs do not establish device durability,
  a performance baseline or the frequency of stalls in a real player.

All 12 arms passed the validity and content checks. Of the 84,000 MiB reserved, 81,377.875 MiB were
written as logical payload. No retry. SHA-256 of the 12 pairs of budget and result records, JSON lines with LF,
`c250b46be9e1cd02c51a7312dfb1daf27c97d6fb578d8d73e765d54b66e13304`.
