# Windows background flush batch sizes

Only 8 MiB qualified for an engine trial. This single-file measurement cannot establish
whether [playback during a download](windows-audit-open.md#playback-at-running-checkpoints)
meets the 50 ms target.

## Method

On 2026-12-27 UTC at `d6bfe4e`, the [Windows candidate](windows-host.md#environment) ran
`python -X utf8 -B tools/check.py windows-writeback --run --batches` as an ordinary user.
Local NTFS, AC power, Defender enabled, no competing builds or downloads. Offline build
with Rust 1.99.1, x64 MSVC Release and uv Python.

The [worker](../../bench/file_io/stall.rs) used the [same shuffled sparse layout](windows-scattered.md#method)
for every batch at a given rate. Each fresh file received cached 16 KiB writes within 1 MiB pieces
for 70 s. Every 50 ms the owner read a complete piece. The only variable at each rate was
the number of MiB written between [helper requests](../../bench/file_io/stall/flush.rs).
Each request flushed the file through a separately opened handle with verified identity.
At most one request was outstanding. At each checkpoint the owner drained the helper and
flushed the file itself. The next checkpoint was due 30 s after the previous one returned.

The [selection rule](../../docs/guides/performance-testing.md#windows-刷盘批量) required both
checkpoints under 50 ms and all read and write waits at most 50 ms in each run. No multiplier.
The [supervisor](../../bench/file_io/batches.py) compared exact nanoseconds in two reversed
rounds at 150 MiB/s. Only the largest qualifying batch went to two confirmations at 50 MiB/s.
Both had to pass.

## Results in run order

Rates include the entire 70 s. Checkpoints include the drain. Final measures the separate
drain and owner flush after the window. Count gives the number of helper requests. Early gives their
nearest-rank p50 / p95 / maximum. All times are in ms except recovery in seconds, measured
from the second checkpoint's return to the earlier of the last read and write completions
within the window.

| Run | Cap MiB/s | Batch MiB | MiB/s | Checkpoints | Final | Count | Early | Recovery s |
|---|---:|---:|---:|---|---:|---:|---|---:|
| 1 | 150 | 128 | 149.086 | 52.132 / 63.058 | 30.015 | 81 | 71.110 / 88.783 / 102.114 | 9.834 |
| 2 | 150 | 32 | 149.844 | 8.141 / 15.054 | 12.912 | 327 | 20.175 / 28.468 / 60.725 | 9.927 |
| 3 | 150 | 8 | 149.817 | 2.421 / 3.229 | 6.126 | 1,310 | 7.615 / 10.277 / 47.196 | 9.944 |
| 4 | 150 | 8 | 149.929 | 3.379 / 4.940 | 5.162 | 1,311 | 7.559 / 10.140 / 41.993 | 9.941 |
| 5 | 150 | 32 | 149.723 | 7.406 / 11.149 | 79.338 | 327 | 19.985 / 28.300 / 74.287 | 9.931 |
| 6 | 150 | 128 | 149.148 | 53.591 / 54.723 | 38.671 | 81 | 70.900 / 99.499 / 113.941 | 9.841 |
| 7 | 50 | 8 | 49.991 | 4.975 / 7.155 | 2.751 | 437 | 6.641 / 8.674 / 48.228 | 9.938 |
| 8 | 50 | 8 | 49.993 | 4.180 / 4.986 | 3.845 | 437 | 6.986 / 8.525 / 41.252 | 9.941 |

Nearest-rank p50 / p95 / maximum in ms. Service starts at the call. Write service includes
triggering the helper when due. Wait starts at the scheduled deadline and ends on completion.
CPU and process write bytes cover the whole worker including verification. Process counters
include pipe output and cannot give physical disk traffic.

| Run | Read service | Read wait | Write service | Write wait | CPU s/GiB | Write bytes |
|---|---|---|---|---|---:|---:|
| 1 | 0.095 / 0.199 / 2.203 | 0.343 / 0.627 / 52.661 | 0.007 / 0.022 / 41.410 | 0.280 / 0.524 / 63.706 | 1.194 | 10,943,031,342 |
| 2 | 0.093 / 0.215 / 1.079 | 0.350 / 0.652 / 8.459 | 0.008 / 0.022 / 18.378 | 0.281 / 0.527 / 18.843 | 1.159 | 10,998,645,448 |
| 3 | 0.089 / 0.214 / 1.745 | 0.343 / 0.627 / 29.837 | 0.008 / 0.023 / 29.868 | 0.283 / 0.530 / 30.406 | 1.286 | 10,996,673,811 |
| 4 | 0.091 / 0.218 / 0.868 | 0.348 / 0.617 / 3.982 | 0.008 / 0.023 / 7.401 | 0.281 / 0.527 / 7.912 | 1.319 | 11,004,898,602 |
| 5 | 0.087 / 0.186 / 2.050 | 0.350 / 0.628 / 17.731 | 0.007 / 0.022 / 55.832 | 0.284 / 0.531 / 56.386 | 1.165 | 10,989,814,473 |
| 6 | 0.087 / 0.185 / 4.753 | 0.351 / 0.620 / 54.167 | 0.007 / 0.022 / 51.257 | 0.283 / 0.531 / 55.449 | 1.185 | 10,947,602,478 |
| 7 | 0.086 / 0.204 / 0.403 | 0.347 / 0.647 / 5.333 | 0.010 / 0.039 / 3.352 | 0.282 / 0.527 / 7.532 | 1.632 | 3,669,429,926 |
| 8 | 0.084 / 0.197 / 0.306 | 0.344 / 0.624 / 4.503 | 0.010 / 0.036 / 4.626 | 0.281 / 0.525 / 5.398 | 1.532 | 3,669,544,614 |

All eight runs passed the timing, recovery and content checks, with 1,399 reads per run.
The six high-rate runs wrote 62,828.28125 MiB of 63,000 MiB. Confirmations wrote
6,998.859375 MiB of 7,000 MiB. Total logical payload was 69,827.140625 MiB. No retries.
The [raw records](https://github.com/open-amu/ito/pull/74#issuecomment-8110591334) span ten numbered comments.
Join the code blocks in order without separators. Preserve the internal line breaks
and add one final LF. SHA-256 of the eight pairs of budget and result records
`d22d76009bd411aaf015159cb5cedac61c99964fdc8ac29c9dbd5cf85ec4ad46`.

## Selection

- **128 MiB** missed all four checkpoints. The longest write waits in runs 1 and 6
  spanned the second checkpoint. The writes themselves took just 44 and 25 µs.
- **32 MiB** passed run 2. Both checkpoints in run 5 were under 12 ms, but one write
  due at 54.261 s waited 56.386 ms. That write took 51 µs in service. A different
  write took 55.832 ms in service. The entire 56.386 ms wait fell inside a 74.287 ms
  helper flush, outside both checkpoints. Overlap alone cannot identify the cause.
  Neither the helper duration nor the 79.338 ms final flush entered the decision.
- **8 MiB** met every limit in runs 3 and 4 and both confirmations. Across those four
  runs the longest checkpoint took 7.155 ms, read wait 29.837 ms and write wait 30.406 ms.
  At 150 MiB/s the ratios of 8 to 32 MiB were 1.000 and 1.001 for throughput, 1.109 and
  1.132 for CPU seconds per GiB. Two capped pairs cannot establish a stable CPU cost or
  predict uncapped throughput. The [owner's obligations](../decisions/batched-writeback.md#invariants-and-reconsideration)
  still apply to any engine trial.
