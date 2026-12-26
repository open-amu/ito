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
