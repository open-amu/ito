# Mac and Windows ratios

The [three network diagnostics](../../docs/guides/performance-testing.md#同一提交的网络对照) on both machines, compared by the ratios each machine gives. Absolute
speeds are never compared between the two. Diagnostics only, no [threshold](../decisions/throughput-claims.md) and no reference admission.

- **Mac:** `d63b7af`, 2026-12-26 UTC, Apple M5 Pro with 24 GiB, macOS 27.3.1, internal APFS volume, AC power,
  ordinary user, no builds running. Rust 1.99.1, Apple clang 21.0.0, CMake 4.5.2. Each build checked 230 commands
  and traced 191 objects.
- **Windows:** [candidate results](windows-benchmarks.md). Throughput at `1ba7a07`, which has the same code as `d63b7af`.
  Contention and playback at `3c09ce8`, with the same engine code but a playback receiver that still wrote through.
  On the Mac the receiver uses the system cache at both commits.

## Transfer

Median Ito rate divided by median bare rate, with the range of the three paired ratios.

| Piece | Phase | Mac | Mac range | Windows | Windows range |
|---|---|---|---|---|---|
| 1 MiB | Download | 0.913 | 0.898–0.988 | 1.691 | 1.539–1.775 |
| 4 MiB | Download | 0.911 | 0.911–0.949 | 1.813 | 1.602–1.866 |
| 1 MiB | Seed | 1.089 | 1.083–1.380 | 1.466 | 1.375–5.920 |
| 4 MiB | Seed | 0.951 | 0.924–0.986 | 1.349 | 1.069–1.818 |

- All six Mac downloads were slower than their bare partner, all six Windows downloads were faster.
- A Windows ratio above 1 does not show that Ito's file path is cheap there. The
  [file diagnostic](windows-host.md#file-diagnostic) measured managed appends at about twice the p95 of plain ones. The
  ratio also moves with the bare driver, and nothing here explains the bare rate on Windows.
- The Mac gap is not a start effect. After the first 4 MiB the median download rate was 159 against 181 MiB/s at
  1 MiB pieces and 158 against 182 at 4 MiB. Ito was ahead during the first 4 MiB.
- Three pairs of 64 MiB with encryption are too short for a claim about long downloads.

| Piece | Phase | Mac bare MiB/s | Mac Ito MiB/s |
|---|---|---|---|
| 1 MiB | Download | 173.89 | 158.80 |
| 4 MiB | Download | 174.10 | 158.65 |
| 1 MiB | Seed | 344.58 | 375.39 |
| 4 MiB | Seed | 340.92 | 324.11 |

Both controls verified all pieces and served 64 MiB without a host pump. All 14 transfers passed the byte comparison.

## Playback during uploads

Read time with uploads divided by read time without, p50 / p95, 100 reads per cell after the download.

| Piece | Pattern | Mac first | Windows first | Mac second | Windows second |
|---|---|---|---|---|---|
| 16 KiB | Cold | 2.563 / 2.683 | 2.454 / 2.676 | 2.593 / 3.036 | 2.572 / 2.526 |
| 16 KiB | Same | 2.610 / 2.839 | 2.651 / 2.229 | 2.757 / 3.048 | 2.755 / 3.249 |
| 16 KiB | Cross | 2.509 / 2.585 | 2.567 / 2.384 | 2.571 / 2.821 | 3.228 / 3.108 |
| 1 MiB | Cold | 1.315 / 1.514 | 1.243 / 1.309 | 1.447 / 1.711 | 1.543 / 1.878 |
| 1 MiB | Same | 1.479 / 1.755 | 1.833 / 1.892 | 1.480 / 1.810 | 1.588 / 1.740 |
| 1 MiB | Cross | 1.435 / 1.518 | 1.483 / 1.401 | 1.373 / 1.416 | 1.305 / 1.338 |
| 4 MiB | Cold | 1.250 / 1.652 | 1.159 / 1.272 | 1.178 / 1.595 | 1.436 / 1.420 |
| 4 MiB | Same | 1.192 / 1.550 | 1.231 / 1.400 | 1.218 / 1.640 | 1.175 / 1.459 |
| 4 MiB | Cross | 1.129 / 1.336 | 1.123 / 1.201 | 1.106 / 1.335 | 1.184 / 1.270 |

Both machines show the same pattern: roughly 2.2 to 3.2 times at 16 KiB, and less as pieces grow. The slowdown at 16 KiB
is therefore not specific to Windows. `Resident` reads take a few µs, so their ratios are left out. The Mac times:

| Piece | Pattern | First off µs | First seed µs | Second off µs | Second seed µs |
|---|---|---|---|---|---|
| 16 KiB | Cold | 105.6 / 123.8 | 270.6 / 332.0 | 105.2 / 117.5 | 272.8 / 356.8 |
| 16 KiB | Same | 107.0 / 123.0 | 279.4 / 349.1 | 101.3 / 114.6 | 279.3 / 349.3 |
| 16 KiB | Cross | 183.0 / 207.2 | 459.0 / 535.6 | 179.6 / 207.0 | 461.7 / 584.0 |
| 16 KiB | Resident | 2.8 / 4.0 | 3.6 / 16.2 | 2.9 / 3.8 | 3.8 / 8.8 |
| 1 MiB | Cold | 649.8 / 691.6 | 854.4 / 1046.9 | 590.5 / 620.1 | 854.3 / 1060.8 |
| 1 MiB | Same | 575.7 / 612.3 | 851.3 / 1074.6 | 560.2 / 586.2 | 829.2 / 1061.2 |
| 1 MiB | Cross | 1025.9 / 1123.1 | 1472.4 / 1705.2 | 1099.8 / 1160.0 | 1509.7 / 1642.1 |
| 1 MiB | Resident | 3.1 / 4.1 | 4.8 / 28.9 | 3.0 / 4.0 | 5.5 / 24.9 |
| 4 MiB | Cold | 1993.2 / 2089.2 | 2490.8 / 3451.8 | 2066.1 / 2144.3 | 2433.9 / 3419.7 |
| 4 MiB | Same | 2055.0 / 2131.5 | 2450.3 / 3303.8 | 1984.1 / 2075.5 | 2417.0 / 3404.6 |
| 4 MiB | Cross | 3853.6 / 3992.4 | 4351.6 / 5335.0 | 3907.1 / 4036.9 | 4320.2 / 5389.2 |
| 4 MiB | Resident | 3.0 / 4.1 | 17.0 / 39.5 | 3.0 / 4.0 | 8.2 / 22.8 |

All six arms passed with 4,800 timed reads. Every download took 4.00 to 4.03 s under the 16 MiB/s limit. Uploads
sent 6,111,232, 7,792,460 and 7,094,272 bytes before the download ended at 16 KiB, 1 MiB and 4 MiB.

## Queue contention in memory

Last callback with 32 cold uploads divided by the same without uploads, p50 / p95, 100 trials per arm.

| Piece | Mac, one piece | Windows, one piece | Mac, two pieces | Windows, two pieces |
|---|---|---|---|---|
| 16 KiB | 1.065 / 0.873 | 0.312 / 0.241 | 0.971 / 1.098 | 0.353 / 0.441 |
| 1 MiB | 1.342 / 1.273 | 1.069 / 0.919 | 1.192 / 1.213 | 1.255 / 0.823 |
| 4 MiB | 1.133 / 1.151 | 0.989 / 1.026 | 1.138 / 1.152 | 0.983 / 1.002 |

On the Mac queued uploads cost a foreground read up to about a third. On Windows a 16 KiB read finished sooner with
uploads queued. The Mac shows no such effect and the cause is not measured.

## Write budget and digests

The Mac run charged 4,864 MiB of logical payload: 2,688 for throughput, 768 for playback sources and senders, and
64 MiB for each of 19 complete and three interrupted receivers. Digests use the same rules as the Windows page.

- Contention `7ca86c0dd12776a0d7dee54cf32ce8aecd88a6e4c48531987e3c78ceeefaa775`
- Throughput `ce1e60843fa48a884916196db4bc0f85c3a83df9d105e20ee3417490829adcaf`
- Playback `a641613f8659adb08bee959ae3294df7b99f03fa9417b6c35c055f08a2b3271c`
