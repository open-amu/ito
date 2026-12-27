# Windows scattered writeback

On 2026-12-26 UTC, the [Windows candidate](windows-host.md#environment) at `f81aac9` ran
`python -X utf8 -B tools/check.py windows-writeback --run --scattered` as an ordinary user.
Local NTFS, AC, Defender enabled, no cache purge, other transfers or concurrent builds.
MSVC x64 Release, Rust 1.99.1, uv Python 3.13.18. This is a diagnostic of one file.
It cannot predict the stalls of a network session with path audits and piece checks.

## Method

Use the [same 70 s workload](windows-writeback.md#test) and [decision rule for this comparison](../../docs/guides/performance-testing.md#windows-分散写入).
A flushes on the owner. B also requests a flush every 128 MiB written, with at most one
outstanding on a separately opened handle. Compare volume and file IDs before starting.
The checkpoint includes the drain and owner flush. The next is due 30 s after that returns.
Final sync is separate. Recovery is the earlier of the last read and write completions
within 70 s, measured from the second return. Require at least 5 s.

- Use [sparse creation](windows-sparse.md) and 16 KiB writes into 1 MiB pieces.
  [Shuffle](../../bench/file_io/stall/pieces.rs) 3,500 or 10,500 slots by descending swaps
  using xorshift32 seeded with `0x67af8213`, once before timing. The first zero-based
  slot is 1,445 or 2,945. Each cap uses the same order across arms and rounds.
- Tag blocks by arrival. Read only completed pieces, cycling through the first 16 arrivals
  every 50 ms. After close, check every written block, internal holes including the tail
  of a partial piece, and the exact end of the file. Never wrap or preallocate.
- The owner uses the same synchronization as the [append comparison](windows-writeback.md).
  Independent handles share a [stream cache](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ns-wdm-_section_object_pointers).
  Overlap by itself cannot identify a lock or the reason for a delay.

## Results in run order

Times in ms except recovery. Early flushes show p50 / p95 / maximum. Throughput uses
the entire 70 s. Rounds are runs 1–4 and 5–8.

| Run | Arm | Cap MiB/s | MiB/s | Checkpoints | Final | Early | Recovery s |
|---|---|---:|---:|---:|---:|---:|---:|
| 1 | A | 50 | 49.443 | 380.266 / 400.972 | 180.518 | — | 9.168 |
| 2 | B | 50 | 49.953 | 39.158 / 23.602 | 19.099 | 62.641 / 71.965 / 72.075 | 9.888 |
| 3 | B | 150 | 148.972 | 52.013 / 56.451 | 30.399 | 71.907 / 92.996 / 170.811 | 9.841 |
| 4 | A | 150 | 147.306 | 641.261 / 616.429 | 467.751 | — | 8.692 |
| 5 | A | 150 | 147.474 | 603.321 / 576.426 | 473.830 | — | 8.771 |
| 6 | B | 150 | 149.133 | 50.921 / 68.041 | 30.001 | 70.826 / 91.597 / 149.059 | 9.831 |
| 7 | B | 50 | 49.955 | 33.717 / 26.217 | 15.142 | 64.672 / 75.216 / 82.057 | 9.890 |
| 8 | A | 50 | 49.462 | 378.417 / 375.389 | 213.983 | — | 9.196 |

Nearest-rank p50 / p95 / maximum in ms. Service starts at the call. Wait includes
the time from the scheduled deadline to the call, including any owner checkpoint.
CPU seconds per GiB and process write bytes cover the whole worker including verification.

| Run | Read service | Read wait | Write service | Write wait | CPU s/GiB | Write bytes |
|---|---|---|---|---|---:|---:|
| 1 | 0.086 / 0.196 / 0.326 | 0.371 / 0.632 / 382.072 | 0.011 / 0.037 / 0.383 | 0.280 / 0.523 / 402.029 | 1.359 | 3,629,195,093 |
| 2 | 0.084 / 0.187 / 0.333 | 0.349 / 0.645 / 39.517 | 0.010 / 0.038 / 8.119 | 0.283 / 0.529 / 39.620 | 1.757 | 3,666,600,514 |
| 3 | 0.090 / 0.196 / 4.229 | 0.344 / 0.645 / 52.496 | 0.007 / 0.021 / 47.850 | 0.283 / 0.530 / 57.131 | 1.240 | 10,934,642,718 |
| 4 | 0.093 / 0.207 / 0.381 | 0.352 / 0.636 / 641.637 | 0.008 / 0.024 / 1.207 | 0.281 / 0.525 / 642.726 | 1.102 | 10,812,383,065 |
| 5 | 0.088 / 0.190 / 0.405 | 0.340 / 0.651 / 603.554 | 0.008 / 0.023 / 0.879 | 0.281 / 0.526 / 604.724 | 1.048 | 10,824,687,448 |
| 6 | 0.089 / 0.201 / 4.189 | 0.344 / 0.634 / 51.013 | 0.007 / 0.022 / 44.955 | 0.281 / 0.526 / 68.611 | 1.298 | 10,946,504,734 |
| 7 | 0.083 / 0.187 / 0.340 | 0.355 / 0.632 / 34.048 | 0.011 / 0.038 / 7.452 | 0.282 / 0.528 / 34.357 | 1.716 | 3,666,747,971 |
| 8 | 0.082 / 0.188 / 0.342 | 0.350 / 0.623 / 378.899 | 0.011 / 0.035 / 1.503 | 0.281 / 0.525 / 379.482 | 1.165 | 3,630,620,502 |

All eight runs passed the timing and content checks, with 1,399 reads per run. AC held at
every preflight and after each run. Logical payload was 55,418.890625 MiB of 56,000 MiB.
No retries. SHA-256 of the eight pairs of LF-terminated budget and result records
`c57d92ad0956be948891b9a3797d42c7ee5f051555ce022dd8c03478bf03ffa2`.

## Decision

Keep A. The [supervisor](../../bench/file_io/stalls.py) selected A without changing any limit.

- At 50 MiB/s, B met the checkpoint and wait limits in both rounds. At 150 MiB/s,
  all four B checkpoints exceeded 50 ms. Both rounds also missed both wait limits.
  A's longest write in service at this cap was 1.207 ms in round one and 0.879 ms in
  round two. No control at either cap triggered the 1.25 multiplier.
- In run 3, the owner spent 52.012 and 56.451 ms in its own sync. In run 6 it spent
  50.920 and 1.947 ms there. The last checkpoint first spent 66.094 ms draining the
  helper. Excluding that wait would hide a stall. The longest write waits in runs 3 and 6
  spanned the second checkpoint. The writes took only 35 and 21 µs in service.
- B/A throughput ratios were 1.010 and 1.010 at 50 MiB/s, 1.011 and 1.011 at 150 MiB/s.
  Two pairs per cap cannot establish a stable speedup. The outcome rests on individual
  stalls. The helper would leave the [owner obligations](../decisions/batched-writeback.md#windows)
  unchanged.
- A still stalled for hundreds of milliseconds here. The short flushes in the
  [4 GiB transfer](windows-sparse.md#playback-at-running-checkpoints) depended on the
  audit open requesting data access. The [engine comparison](windows-audit-open.md#playback-at-running-checkpoints)
  reproduced the long stalls without that access. The mechanism remains unknown.
