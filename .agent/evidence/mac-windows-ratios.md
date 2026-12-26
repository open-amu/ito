# Mac and Windows ratios

The [three network diagnostics](../../docs/guides/performance-testing.md#同一提交的网络对照) on both machines, compared by the ratios each machine gives. Absolute
speeds are never compared between the two. Diagnostics only, no [threshold](../decisions/throughput-claims.md) and no reference admission.

- **Mac:** `d63b7af`, throughput again at `5ecabc8`, 2026-12-26 UTC, Apple M5 Pro with 24 GiB, macOS 27.3.1, internal APFS volume, AC power,
  ordinary user, no builds running. Rust 1.99.1, Apple clang 21.0.0, CMake 4.5.2. Each build checked 230
  commands, 231 at `5ecabc8`, and traced 191 objects.
- **Windows:** [candidate results](windows-benchmarks.md). Contention and playback at `3c09ce8`, with the same engine code but a playback receiver that still wrote through.
  On the Mac the receiver uses the system cache at both commits.

## Transfer

The [Windows transfer](windows-benchmarks.md#transfer) at `176da00` used the same [allowance](../../native/ito-lt-sys/probe/throughput/startup.cpp)
as the Mac at `5ecabc8`. MSVC required a parameter rename. The [engine](../../native/ito-lt-sys/cpp/torrent/startup.cpp)
was unchanged. Each Windows range covers three pairs at that size.
The [later Windows results](windows-audit-open.md#transfer) use sparse files and narrower audit rights.

| Piece | Phase | Windows Ito / bare | Paired range |
|---|---|---|---|
| 1 MiB | Download | 0.556 | 0.537–0.560 |
| 1 MiB | Seed | 1.785 | 1.769–1.942 |
| 4 MiB | Download | 0.658 | 0.548–0.750 |
| 4 MiB | Seed | 1.617 | 1.576–1.630 |

A separate Windows experiment at local base `12883aa` used an instrumented copy of the bare peer.
With zero initial quota, 7 of 8 waited 431–488 ms for receive credit. With 768 MiB each way none of
8 did. The rates rose from 80.62 to 164.76 MiB/s at 1 MiB and 82.04 to 153.70 at 4 MiB. One pair
reversed after a longer setup. This cost 3 GiB. SHA-256 of 16 interleaved samples with wait counters,
sorted compact JSON lines with LF, `89ae393a5f7ae680bcb0dd5f399a662d0acbeb1f3722d0278c66bef7012ef306`.

On the Mac no transfer showed such a wait, and the credit left the ratios about the same. Each ratio is the median
Ito rate divided by the median bare rate, the range covers the three pairs.

| Piece | Phase | Bare / Ito MiB/s | Ratio | Range | Ratio at `d63b7af`, without credit |
|---|---|---|---|---|---|
| 1 MiB | Download | 174.82 / 157.90 | 0.903 | 0.870–0.930 | 0.913 |
| 4 MiB | Download | 179.91 / 162.69 | 0.904 | 0.897–0.923 | 0.911 |
| 1 MiB | Seed | 347.86 / 380.43 | 1.094 | 1.037–1.094 | 1.089 |
| 4 MiB | Seed | 340.59 / 328.93 | 0.966 | 0.956–0.974 | 0.951 |

- All six Mac downloads were slower than their bare partner. The gap is not a start effect: after the first 4 MiB
  the median rate was 158 against 181 MiB/s at 1 MiB pieces and 163 against 188 at 4 MiB.
- On Windows, even after the first 4 MiB the median managed rate was 117 against 205 MiB/s
  at 1 MiB pieces and 152 against 251 at 4 MiB. The rates in the tables include the entire payload.
- Three pairs of 64 MiB with encryption are too short for a claim about long downloads.

Both Mac controls verified all pieces and served 64 MiB without a host pump. All 14 Mac transfers passed the byte comparison.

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

At `d63b7af` the Mac charged 4,864 MiB of logical payload: 2,688 for throughput, 768 for playback sources and
senders, and 64 MiB for each of 19 complete and three interrupted receivers. The rerun charged another 2,688 MiB. Digests use the same rules as the Windows page.

- Contention `7ca86c0dd12776a0d7dee54cf32ce8aecd88a6e4c48531987e3c78ceeefaa775`
- Throughput `5ecabc8` `e2cf869a2a6a62ae7a9d790b3f349d7ea428215f11c3ba224818cb9e4bdc5771`
- Throughput `d63b7af` `ce1e60843fa48a884916196db4bc0f85c3a83df9d105e20ee3417490829adcaf`
- Playback `a641613f8659adb08bee959ae3294df7b99f03fa9417b6c35c055f08a2b3271c`
