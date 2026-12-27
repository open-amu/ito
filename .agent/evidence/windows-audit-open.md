# Windows member reopens

At `f2ea9e8` on 2026-12-26 UTC, omitting `FILE_READ_DATA` from the temporary leaf reopen
cut the median time of the whole audit by more than 90% in both rounds. Adopt the change
while a separate data pin is live. The measurements do not identify a particular filter
or explain every per-block cost.

## Method

Isolated instrumentation on the [candidate](windows-host.md#environment), local NTFS, AC,
ordinary user, Defender real-time protection on, no exclusion or cache changes. Release
x64 MSVC, Rust 1.99.1. No other builds or transfers. Start a fresh group per round and pin
one [sparse payload](windows-sparse.md) under its generated name. In each of 64 windows
write 128 new 16 KiB blocks in order. Replay the same nonzero pattern in round two.
Check all bytes after the final flush. Two rounds used 256 MiB of logical payload with no
retry. Metadata and builds are separate.

Immediately after each 2 MiB window, run [the pin audit](../../adapters/ito-fs/src/pin.rs)
twice on the same file, alternating AB and BA. Reverse the starting order for round two.
The first write starts with a fresh audit permit. Abort on any unpaired payload reopen
inside a write window. Each pair renews the permit. This extra sampling is confined to
the comparison. Timers for nested operations overlap.

- A requested `READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_READ_DATA`. B omitted only
  `FILE_READ_DATA`. Both requested `SYNCHRONIZE` for the [synchronous open](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntcreatefile).
  Keep the full data pin because a metadata open alone cannot enforce the same
  [sharing checks](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fsa/8c0e3f4f-0729-49f4-a14d-7f7add593819).
- Keep the owner, DACL, integrity, identity, type, size, link count and stamp checks.
  The [named stream](../../adapters/ito-winfs-sys/src/open/stream.rs) still opens separately
  with data access. [Sharing is per stream](https://learn.microsoft.com/en-us/windows/win32/fileio/file-streams).
  An exclusive stamp handle still [blocks the audit](../../tests/platform/windows/records.rs).

## Timing

Median / nearest-rank p95 in microseconds, 64 observations per arm per round. Each order
contributes 32. The primary measure is the time in the leaf `NtCreateFile` call.

| Interval | Round 1 A | Round 1 B | Round 2 A | Round 2 B |
|---|---:|---:|---:|---:|
| Leaf open | 5,109.25 / 6,205.30 | 7.30 / 8.60 | 5,593.15 / 7,371.70 | 7.60 / 9.50 |
| Leaf open and private checks | 5,214.50 / 6,236.50 | 23.40 / 27.80 | 5,698.20 / 7,451.00 | 23.40 / 26.90 |
| Stamp verification | 179.15 / 246.60 | 43.20 / 49.30 | 176.85 / 222.60 | 42.10 / 46.20 |
| Complete audit | 5,945.00 / 6,891.50 | 561.35 / 1,031.40 | 6,412.70 / 8,180.20 | 539.25 / 1,110.40 |

Taking the first open alone, A/B medians were 5,196.30/7.25 and 5,800.90/7.15 µs.
In second position they were 4,979.05/7.40 and 5,560.85/7.90 µs. The order did not reverse
the result. The ratios of medians B/A were 0.00143 and 0.00136, both below the 0.5 cutoff.
The central 95% intervals were 0.00136–0.00152 and 0.00129–0.00142. Resample adjacent
pairs of windows together to preserve order balance, 32 blocks per draw, 4,096 draws per
round with Python 3.13 seed 72. This cannot capture variation between machines or sessions.

SHA-256 of 256 LF-terminated JSON rows in run order
`385b38cf4d30b3e6241b87ed71b4ebb9a38109d1045262de5267116437edafeb`.

## Transfer

On the same candidate at `74ac1a9`, `python -X utf8 -B tools/check.py network throughput`
passed two controls and 12 timed transfers under the [same limits](windows-benchmarks.md#transfer).
The production path checks the pin on every transfer and the path on the same byte and time
schedule as before. There are no paired audit timers in the transfer binary.

| Piece MiB | Phase | Bare / Ito MiB/s | Ito / bare | Paired range | Bare p50/p95 ms | Ito p50/p95 ms |
|---|---|---|---:|---|---|---|
| 1 | Download | 242.31 / 201.92 | 0.833 | 0.718–1.130 | 264 / 358 | 317 / 368 |
| 1 | Seed | 147.66 / 259.42 | 1.757 | 1.546–2.078 | 433 / 465 | 247 / 255 |
| 4 | Download | 232.93 / 187.31 | 0.804 | 0.771–0.911 | 275 / 276 | 342 / 356 |
| 4 | Seed | 158.75 / 264.09 | 1.664 | 1.566–1.665 | 403 / 403 | 242 / 257 |

Ratios divide median rates. Ranges cover the three pairs. Both download ranges span 0.85.
The medians are higher than in the [sparse run](windows-sparse.md#transfer), but the two revisions
ran in separate sessions. These 64 MiB trials cannot establish a stable throughput threshold.

CPU seconds per GiB transferred and process write bytes include startup, both directions and
teardown. Each candidate transferred 384 MiB per piece size. Write counts include pipes.

| Piece MiB | CPU s/GiB bare / Ito | Write bytes bare / Ito |
|---|---|---|
| 1 | 9.29 / 15.21 | 198 / 205,903,877 |
| 4 | 9.17 / 14.71 | 198 / 205,903,876 |

Logical payload including sources and sinks used 2,688 MiB of 3 GiB without a retry.
SHA-256 of the 19 JSON lines in stdout order with one LF each
`d1cf1fcb23868cce087fb3dbaf7e10728e3fb419ad7266eecafba67b8d6fadd6`.

## Playback at running checkpoints

On 2026-12-26 UTC, the same Windows candidate ran the [4 GiB diagnostic](windows-checkpoints.md#method)
with 1 MiB pieces and a 56 MiB/s cap. All four runs used one clean checkout on local
NTFS, AC power, an ordinary user and Defender enabled. No other
build or transfer ran alongside a measurement. No cache purge. Rust 1.99.1,
VS 2022 x64 MSVC Release, uv Python 3.13.18. The command for each run was
`python -X utf8 -B tools/check.py network throughput --checkpoints`.

Both revisions create sparse files. The temporary leaf open at `f2ea9e8` (A) requests
data access. At `4df53d8` (B) it omits that right. The order was A, B, B, A.
All four transfers verified 4,096 pieces and the final payload. One earlier build in a
longer path failed the native object check before any transfer or JSON output. The four
runs below used a shorter path and passed that check. No transfer was retried. Logical
payload consumed the full 16 GiB allowance.

Running flushes have `0 < written < 4294967296`. For each read with a nonzero fourth
field, subtract the first timestamp from the third. Its fourth field matches the byte
count at the corresponding flush. Times are in ms. Completion is separate.

| Run | Commit | Running flushes | Extra reads during download | Completion flush | Extra read at completion |
|---|---|---|---|---:|---:|
| 1 | `f2ea9e8` | 12.43 / 12.86 | 16.88 / 16.73 | 13.39 | 17.58 |
| 2 | `4df53d8` | 349.32 / 406.91 | 354.35 / 411.16 | 256.81 | 259.53 |
| 3 | `4df53d8` | 346.80 / 416.59 | 351.43 / 423.21 | 258.30 | 261.06 |
| 4 | `f2ea9e8` | 9.28 / 4.88 | 14.10 / 8.48 | 5.66 | 8.88 |

Regular reads exclude the extra requests. CPU includes the host and player spin loops.
The last column counts process write bytes.

| Run | Duration s | MiB/s | Regular reads | p50 / p95 / max ms | CPU s/GiB | Write bytes |
|---|---:|---:|---:|---|---:|---:|
| 1 | 75.260 | 54.42 | 662 | 4.02 / 13.06 / 19.10 | 24.13 | 4,296,573,303 |
| 2 | 75.592 | 54.19 | 676 | 2.56 / 5.17 / 32.67 | 29.89 | 4,296,575,073 |
| 3 | 75.650 | 54.14 | 676 | 2.46 / 4.72 / 32.97 | 29.73 | 4,296,575,369 |
| 4 | 75.423 | 54.31 | 664 | 3.90 / 13.55 / 22.57 | 24.99 | 4,296,574,548 |

The three slowest progress queries took 352, 281 and 253 ms in run 2 and 347, 292 and
242 ms in run 3, compared with maxima of 23 and 9 ms in runs 1 and 4.

All four running flushes and all six extra reads at `4df53d8` exceeded 50 ms.
The longest regular read at that revision took 32.97 ms. After switching back, both
the flushes and the extra reads were under 50 ms. The deliberately timed requests
show how long playback waited during a flush. They cannot establish how often this
happens or why the control flushed faster. Keep the cheaper audit for its measured
cost reduction and reconsider background flushing. The
[earlier short flushes](windows-sparse.md#playback-at-running-checkpoints)
predate the change in access rights.

SHA-256 of each run's three JSON records in stdout order, one LF after each record.

- [Run 1](https://github.com/open-amu/ito/pull/72#issuecomment-8103326903) `193cb603d578075861b0a5fb2d002bac1e027aa8a9f015d2086cc31c766705f4`
- [Run 2](https://github.com/open-amu/ito/pull/72#issuecomment-8103327338) `4585c6c223a0fa1f402bab1d187cd9862d0bbbfca19941838baad0745e64c9df`
- [Run 3](https://github.com/open-amu/ito/pull/72#issuecomment-8103327814) `76067ce647829bf56bfdc61a6a39a65f37524c7e277a6332c01922cfa2e3f810`
- [Run 4](https://github.com/open-amu/ito/pull/72#issuecomment-8103328316) `c34352b34791d6d91f2cd3af6c128de661f19e12bc7e7cf85132616adbe39926`
