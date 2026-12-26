# Windows network diagnostics

On 2026-12-26 UTC, `3d12321`, [Windows candidate](windows-host.md#environment),
AC power, ordinary user, local NTFS scratch, no concurrent builds. VS 2022
MSVC 14.44.35207, CMake 3.31.6-msvc6, Ninja 1.12.1, Rust 1.99.1, uv Python
3.13.18. Ran the [three commands](../../docs/guides/performance-testing.md#同一提交的网络对照)
in order. Both transfer programs used the MSVC release profile, a separate
static peer and the audited Cargo archive. Each build checked 231 compile
commands and traced 191 objects. No cache purge.

These are short diagnostics. For Mac repeat the commands on the same commit,
then compare within-machine ratios. No Mac run on this commit is recorded here.
No estimate below establishes a [throughput target](../decisions/throughput-claims.md),
a reference machine or the contribution of a single file operation.

## Foreground reads

`network contention` checked 6,060 trials across 72 conditions. Ratios below
are [submission to last callback](../../native/ito-lt-sys/probe/contention/sample.hpp)
with 32 cold uploads divided by uploads off. Each cell shows p50 / p95,
100 trials in each arm. The host is in memory. No payload writes.

| Piece | Read one piece | Read two pieces |
|---|---|---|
| 16 KiB | 0.369 / 0.279 | 0.383 / 0.319 |
| 1 MiB | 1.021 / 0.693 | 1.143 / 0.912 |
| 4 MiB | 0.947 / 0.957 | 1.034 / 0.944 |

## Transfer

`network throughput` used v1 over encrypted loopback TCP. The source was
uncapped. Each candidate had a 512 MiB/s limit in each direction. Both
candidates verified the same 64 MiB file. The supervisor checked its SHA-256
and compared both copies through EOF. The two controls verified 64 and 16
pieces respectively and served all 64 MiB without a host pump.

Three timed pairs per size ran bare first, managed first, then bare first.
Each ratio divides the managed median rate by the bare median rate. The range
shows individual paired ratios, with too few pairs for a confidence interval.
The short transfers include initial payload ramp-up.

| Piece | Download | Paired range | Seed | Paired range |
|---|---|---|---|---|
| 1 MiB | 0.883 | 0.835–0.966 | 1.943 | 1.337–1.997 |
| 4 MiB | 1.692 | 1.692–1.772 | 1.774 | 1.245–1.882 |

All three 1 MiB downloads were slower on the managed path. All three 4 MiB
downloads were faster. The reversal calls for checking the phases of 1 MiB
downloads before attributing the difference to file access.

[Process counters](../../bench/file_io/counters.py) cover the candidate from
startup through exit. Each row combines three downloads and three uploads,
384 MiB transferred and 192 MiB of verified payload stored locally.

| Piece | Candidate | CPU seconds/GiB transferred | Process write bytes |
|---|---|---|---|
| 1 MiB | bare | 12.50 | 199 |
| 1 MiB | managed | 21.17 | 205,903,877 |
| 4 MiB | bare | 13.88 | 198 |
| 4 MiB | managed | 20.75 | 205,903,875 |

The [Windows I/O count](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-io_counters)
includes pipe writes. The bare process reported only 65–67 bytes per trial even
though the receiver and candidate files both matched. Keep these counts
separate from logical payload and physical disk traffic.

## Playback

`network playback --rounds 100` kept the 16 MiB/s download and 4 MiB/s
upload limits. It returned failure for the 16 KiB seed arm. The off arm
completed, so five arms produced 4,000 timed reads and 40 controls in all.
Only the two larger widths have pairs. They completed 100 observations per
cell, with 1–32 pending uploads for every seed read and zero for every off
read. The supervisor checked the source, the managed file and every complete
receiver. Each summary excludes one control observation.

Ratios below divide seed by off for the same [pattern](../../bench/network/playback/playback.rs)
and ticket position. Cells show nearest-rank p50 / p95. Cold requests a new
window. Same stays inside one piece. Cross reads across a piece boundary.
Resident borrows a preloaded ticket again. There is no bare playback arm and
no p99 inference. The 1 MiB seed arm ran first in its pair, the 4 MiB arm last.

| Piece | Pattern | First read | Second read |
|---|---|---|---|
| 1 MiB | Cold | 1.198 / 1.199 | 1.503 / 1.544 |
| 1 MiB | Same | 1.807 / 1.472 | 1.496 / 1.547 |
| 1 MiB | Cross | 1.393 / 1.328 | 1.208 / 1.195 |
| 1 MiB | Resident | 2.681 / 1.529 | 1.952 / 1.254 |
| 4 MiB | Cold | 1.113 / 1.265 | 1.386 / 1.374 |
| 4 MiB | Same | 1.153 / 1.285 | 1.171 / 1.367 |
| 4 MiB | Cross | 1.043 / 1.087 | 1.138 / 1.201 |
| 4 MiB | Resident | 1.393 / 1.658 | 2.115 / 1.104 |

## Why a pair can be missing

At `75e2c83` the 16 KiB download with uploads off took 50.78 s. With uploads
enabled the [sender](../../bench/network/playback/transfer.rs) stopped at the
overlap assertion. In a separate instrumented run, from the first pump to
second 51 the sender observed two encrypted peers, eligible pieces and two
pending uploads. It sent no payload during the download. There were 4,064
throttles. The benchmark must not substitute a pending request for bytes sent.

In the pinned [libtorrent 2.0.16 settings](https://github.com/arvidn/libtorrent/blob/0a49da5d07a961b8f3e423a3a2ca83517ad8b37d/src/settings_pack.cpp#L121-L125),
Windows defaults to write-through. [Piece verification](https://github.com/arvidn/libtorrent/blob/0a49da5d07a961b8f3e423a3a2ca83517ad8b37d/src/torrent.cpp#L11645-L11654)
then asks the [disk bridge](../../native/ito-lt-sys/cpp/disk/transfer.cpp)
to flush on each piece. The [queue](../../native/ito-lt-sys/cpp/disk/jobs.cpp)
orders writes and hashes ahead of trailing uploads. This is consistent with
the observation. No test isolated either effect. Both policies are unchanged.

On Windows an unsuccessful 16 KiB sender exit before the first download record
leaves a failed group. The [runner](../../bench/network/playback/check.py)
finishes the larger pairs and returns failure. A malformed record, a cleanup
failure or a different group failure still stops the run immediately. Unix
keeps its original stop on the first failure.

## Write budget and digests

The initial 8 GiB allowance underestimated receiver turnover. During the
1 MiB seed arm the maintainer raised the total to 12 GiB to finish the
scheduled 100 rounds with no further runs. Count logical payload across source,
candidate and receivers. Count each interrupted receiver as a full 64 MiB.
Database sidecars, native builds, unit fixtures, logs, identity locks and
file system metadata are outside the payload budget. No measure of wear.

| Attempt | Charge (MiB) | Outcome |
|---|---:|---|
| `b3d0f11` and isolated control | 384 | An inherited Windows directory failed registration. A new protected child passed the same 1 MiB control |
| `75e2c83` | 3,008 | 14 transfers and the first two playback arms. Download ratios 0.740 and 1.467, seed ratios 1.893 and 1.287. Playback stopped at the first missing overlap |
| Traced seed | 192 | Reproduced missing overlap. Removed temporary tracing |
| `3d12321` | 5,440 | 2,688 MiB throughput, 768 MiB playback sources and senders, three partial sinks and 28 complete receivers |

Total charge 9,024 MiB. The fixture corrections determined the reruns. The last run
verified the new failure path after [the group tests](../../bench/network/playback/test_groups.py)
first saw only two of six arms.

SHA-256 of the final contention CSV as written, then the JSON records in
stdout order with one LF per record, including failures and no build output.

- Contention `effd4dba53097c6633668f078b926e94dddc1442a1500498be7cfe9e27f87255`
- Throughput `9294d5804650c3ec43af939814259047e5c39d97fcfd41e292e126dea58f295f`
- Playback `eb6be5e5aa25027235fd1e20eae107239281e7e397a85a93f23f03bdfd211e38`
