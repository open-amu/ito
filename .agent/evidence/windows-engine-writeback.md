# Windows engine writeback during playback

On this machine all four running flushes fell from 318–372 ms to 6.68–11.89 ms.
The four extra playback reads that overlapped them took 10.01–14.89 ms with the
worker, compared with 324–379 ms without it. The delay returned on switching back.

## Method

On 2026-12-27 UTC the [Windows candidate](windows-host.md#environment) used one clean
checkout and local NTFS on AC, as an ordinary user with Defender enabled. No concurrent
build or download, cache purge or retry. Rust 1.99.1, VS 2022 x64 MSVC Release, uv Python.
The order was A, B, B, A. Both revisions create sparse files and [audit without reading
contents](windows-audit-open.md) through temporary handles.

- A, `a32da6f`, keeps cached writes until the owner's normal flushes.
- B, `8bdded4`, starts an [independent background flush](../decisions/batched-writeback.md)
  per 8 MiB of positioned writes to a file. The [batch experiment](windows-writeback-batches.md)
  selected that size before either engine run. The same owner drains and flushes all pins.
  This revision still requested data read access on the independent handle. It reused
  that open for one file. The [narrower open](windows-writeback-open.md) was measured
  separately after these runs.

Each visit ran `python -X utf8 -B tools/check.py network throughput --checkpoints`, then
`python -X utf8 -B tools/check.py network throughput`. The four downloads wrote 16 GiB
and the four throughput comparisons used another 10.5 GiB of logical payload including
sources and receivers. Process write counters include other output such as pipes.

## Playback

The [4 GiB method](windows-checkpoints.md#method) uses 1 MiB pieces, a 56 MiB/s cap
and a separate player. All four transfers verified the payload. For each running
flush use `duration_ns` where `0 < written < 4294967296`. For extra reads use the third
timestamp minus the first wherever the fourth field matches the flush's byte count.
The two running requests and the completion request appear separately. Query gives
the three slowest progress queries. Times in ms.

| Run | Commit | Running flushes | Extra reads | Final flush | Final extra read | Query |
|---|---|---|---|---:|---:|---|
| 1 | a32da6f | 322.13 / 352.56 | 325.25 / 358.35 | 255.72 | 2.36 | 300.22 / 250.66 / 234.31 |
| 2 | 8bdded4 | 11.89 / 10.46 | 14.47 / 14.89 | 13.14 | 15.54 | 3.86 / 3.35 / 2.92 |
| 3 | 8bdded4 | 6.68 / 9.35 | 10.01 / 12.53 | 9.69 | 12.75 | 8.63 / 3.05 / 2.96 |
| 4 | a32da6f | 318.26 / 372.50 | 324.45 / 378.66 | 282.22 | 285.86 | 326.74 / 262.30 / 261.62 |

All eight extra reads during download overlapped the corresponding owner flush.
In run 1 the final extra read started after the flush. The slowest regular read
overlapped that final flush instead. All other final extra reads overlapped.
These wakeups measure the cost of hitting a flush, not how often it occurs.

The [timer](../../bench/network/throughput/running.py) ends at the first progress response
showing full possession. Count only regular reads completed by then. Times in ms.
CPU includes polling by the host and player.

| Run | Duration s | MiB/s | Regular reads | Read p50 / p95 / max | CPU s/GiB | Write bytes |
|---|---:|---:|---:|---|---:|---:|
| 1 | 76.070 | 53.85 | 677 | 2.45 / 4.81 / 260.54 | 30.11 | 4,296,575,386 |
| 2 | 75.344 | 54.36 | 683 | 2.43 / 4.55 / 9.33 | 30.06 | 4,296,575,842 |
| 3 | 75.401 | 54.32 | 684 | 2.45 / 4.89 / 16.18 | 29.31 | 4,296,575,654 |
| 4 | 76.015 | 53.88 | 678 | 2.42 / 4.79 / 29.21 | 29.60 | 4,296,575,909 |

Each running checkpoint follows the previous save by at least 30 s. The save includes
the flush and the other work needed to record progress. Piece counts refer to the two
nonempty records. The flush counter tracks payload bytes written, including pieces
still awaiting hash verification.

| Run | Verified pieces | Save ms | Bytes at flush |
|---|---|---|---|
| 1 | 1649 / 3284 | 327.54 / 358.12 | 1,729,314,816 / 3,443,851,264 |
| 2 | 1646 / 3244 | 17.07 / 14.99 | 1,726,021,632 / 3,401,908,224 |
| 3 | 1649 / 3242 | 12.77 / 13.47 | 1,729,560,576 / 3,400,187,904 |
| 4 | 1621 / 3266 | 323.82 / 377.43 | 1,700,200,448 / 3,425,484,800 |

With B all four running flushes, all four corresponding extra reads and every regular
read took under 50 ms. The slowest progress query per visit fell from 300–327 ms
to 3.86–8.63 ms. At the 56 MiB/s cap the download rate changed by less than 1%.
The two B visits used similar CPU time per GiB to A in this polling workload.

## Throughput

The [short transfer](windows-benchmarks.md#transfer) uses 64 MiB in each direction.
All eight unserviced controls and 48 timed transfers passed. Each visit has three
pairs per piece size. Rates are medians in MiB/s. Ratios divide the Ito median by
the bare median. Parentheses give the range of the individual paired ratios.

| Run | Piece MiB | Download bare / Ito | Ratio | Seed bare / Ito | Ratio |
|---|---:|---|---|---|---|
| 1 | 1 | 227.67 / 196.14 | 0.862 (0.736–1.005) | 140.58 / 285.73 | 2.033 (1.783–2.066) |
| 1 | 4 | 212.39 / 185.92 | 0.875 (0.802–0.936) | 146.60 / 251.60 | 1.716 (1.630–1.807) |
| 2 | 1 | 242.80 / 207.98 | 0.857 (0.783–0.913) | 138.98 / 266.13 | 1.915 (1.828–2.097) |
| 2 | 4 | 243.52 / 179.81 | 0.738 (0.661–0.790) | 153.66 / 253.81 | 1.652 (1.518–1.769) |
| 3 | 1 | 205.45 / 197.73 | 0.962 (0.949–1.001) | 129.10 / 261.46 | 2.025 (1.894–2.025) |
| 3 | 4 | 228.28 / 175.54 | 0.769 (0.677–1.214) | 143.34 / 258.31 | 1.802 (1.609–1.802) |
| 4 | 1 | 226.73 / 186.12 | 0.821 (0.747–1.157) | 147.61 / 277.06 | 1.877 (1.877–1.933) |
| 4 | 4 | 191.06 / 188.42 | 0.986 (0.949–1.081) | 142.19 / 253.55 | 1.783 (1.695–1.866) |

Across six trials per mode and piece size, the following comparison also pairs managed
transfers directly by trial number, runs 2 with 1 and 3 with 4. The B / A column divides
median rates. The range spans the six individual B / A ratios. All four ranges include 1.

| MiB | Phase | A Ito MiB/s | B Ito MiB/s | B / A | Paired range | Ito / bare A | Ito / bare B |
|---|---|---:|---:|---:|---|---:|---:|
| 1 | download | 186.60 | 197.88 | 1.060 | 0.970–1.129 | 0.821 | 0.899 |
| 1 | seed | 281.39 | 265.54 | 0.944 | 0.834–1.081 | 1.973 | 1.975 |
| 4 | download | 187.17 | 177.67 | 0.949 | 0.820–1.130 | 0.958 | 0.761 |
| 4 | seed | 252.93 | 254.69 | 1.007 | 0.971–1.031 | 1.737 | 1.708 |

At 4 MiB the managed median fell 5.1%, while bare download rose from 195.44 to 233.53 MiB/s.
At 1 MiB the managed median rose 6.0%. For both sizes the six B download ratios
against bare span 0.85. These samples cannot establish a stable gain or loss.

Phase durations in ms, nearest-rank p50 / p95 for three trials. CPU seconds per GiB
and process write bytes cover both directions, startup and teardown. Each row covers
384 MiB transferred. Neither the file cache nor other system activity is controlled.

| Run | Piece MiB | Mode | Download | Seed | CPU s/GiB | Write bytes |
|---|---:|---|---|---|---:|---:|
| 1 | 1 | bare | 281.108 / 307.552 | 455.255 / 455.536 | 11.79 | 198 |
| 1 | 1 | managed | 326.299 / 347.477 | 223.987 / 248.141 | 14.75 | 205,903,877 |
| 1 | 4 | bare | 301.331 / 322.254 | 436.575 / 442.258 | 11.63 | 198 |
| 1 | 4 | managed | 344.236 / 375.885 | 254.376 / 254.896 | 15.33 | 205,903,877 |
| 2 | 1 | bare | 263.595 / 276.259 | 460.499 / 481.510 | 10.42 | 198 |
| 2 | 1 | managed | 307.723 / 336.520 | 240.481 / 241.554 | 14.71 | 205,903,876 |
| 2 | 4 | bare | 262.814 / 269.320 | 416.495 / 442.930 | 10.46 | 198 |
| 2 | 4 | managed | 355.936 / 407.636 | 252.160 / 256.503 | 15.21 | 205,903,878 |
| 3 | 1 | bare | 311.508 / 332.058 | 495.745 / 498.682 | 12.71 | 198 |
| 3 | 1 | managed | 323.666 / 331.675 | 244.777 / 263.277 | 14.58 | 205,903,878 |
| 3 | 4 | bare | 280.361 / 421.488 | 446.492 / 459.583 | 9.29 | 197 |
| 3 | 4 | managed | 364.586 / 414.395 | 247.769 / 259.987 | 15.33 | 205,903,876 |
| 4 | 1 | bare | 282.280 / 395.791 | 433.571 / 458.796 | 11.08 | 198 |
| 4 | 1 | managed | 343.870 / 364.219 | 231.001 / 237.406 | 15.04 | 205,903,877 |
| 4 | 4 | bare | 334.978 / 363.504 | 450.113 / 470.101 | 12.04 | 198 |
| 4 | 4 | managed | 339.667 / 350.582 | 252.415 / 253.649 | 15.33 | 205,903,878 |

The [transfer timer](../../bench/network/throughput/check.py) includes the time to first
payload. Only the process counters include process startup and teardown.
Two visits and six pairs per piece size cannot establish steady-state speed.
See [checkpoint and playback waits with four large files and 256 small files](windows-multifile-checkpoints.md).
Other volumes and simultaneous downloads remain unmeasured.

[Mac verification at `91eecc6`](https://github.com/open-amu/ito/pull/74#pullrequestreview-6519075474) on 2026-12-27 compared eight visits on an M5 Pro. All four transfer ratios moved by less than 2% relative to main, with overlapping ranges.

## Receipts

SHA-256 in visit order. For each command take JSON lines in stdout order with one LF
after each line. The first digest covers the three linked playback records. The second
covers the [19 throughput records per visit](https://github.com/open-amu/ito/pull/74#issuecomment-8110590140).

- [Run 1](https://github.com/open-amu/ito/pull/74#issuecomment-8110585746) `56597d9e8297b9de2036b393dbedd452580e16ff1bf384edf82e8a33bdf904ca` / `fd1bdd158652167492b2e7bfc124a8df38ce2c7c486de43d3e85698937611a1b`
- [Run 2](https://github.com/open-amu/ito/pull/74#issuecomment-8110586830) `70d523e2934e2e747fca88a708612367de8653339c5233bc33cf52ed28b47d00` / `5c4c87b0297f9b5c10e0a922eea57dd4fb7cbdd0854d76c6d5ea8d3b639ec36a`
- [Run 3](https://github.com/open-amu/ito/pull/74#issuecomment-8110587919) `2a3581e62c22d2d8d2d1ea026e11c530cab5eba7561bb82d16c9b38272438e25` / `03c11ed5c8f443edfe2830d8a030f801f608121bf2f8d2eb266d8497ac885d1d`
- [Run 4](https://github.com/open-amu/ito/pull/74#issuecomment-8110589049) `9cee08d4875728f1c8688197deb8618b5be82542f3619a302be7b26ea62e0957` / `157af563925fe71452d6b2aa1df5cccc05d9de3a02e141d7c55d0236cf0fdd38`
