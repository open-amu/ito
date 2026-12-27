# Windows checkpoints across multiple files

Both 4 GiB trials met the 50 ms playback and running flush limits while switching
files. Both running flushes in the small-file trial exceeded 700 ms. This is one local NTFS volume.

## Scope

On 2026-12-27 UTC, `fa04cc1` used the engine from [#74](https://github.com/open-amu/ito/pull/74)
as squash-merged in `214a8c2`. The engine tree matches the reviewed `91eecc6`, including
the [narrower writeback open](windows-writeback-open.md). The earlier [single-file
comparison](windows-engine-writeback.md) used `8bdded4` for the worker arm.

The [candidate](windows-host.md#environment) ran Windows x64 MSVC Release with VS 2022,
Rust 1.99.1 and uv Python. One clean checkout on AC as an ordinary user with Defender
enabled, no concurrent build or download, no cache purge. Fresh destinations, 9.75 GiB
of logical payload. No retries, unrestricted transfer or old engine comparison.

Run [the checkpoint command](../../docs/guides/performance-testing.md#windows-下载中的检查点和播放)
with `--files 4 --file-mib 1024` twice (56 MiB/s), then `--files 256 --file-mib 7`
once (24 MiB/s). One selection permits [256 payloads](../../crates/ito-ports/src/files/manifest.rs).
The 1,792 MiB stream is a prefix of the 4 GiB stream. The lower cap lets it cross two
30-second intervals. Keep the original picker, a single plaintext loopback seed,
1 MiB pieces and the same position-derived bytes. All three checked the exact source
byte count, zero uploads, SQLite readback, verified playback and SHA-256 over the closed
files in logical order. Random physical identities never enter the public trace.

## Running checkpoints

Require a switch and at most 50 ms for every running flush and every read overlapping
one in each large trial. No threshold for the small trial. Times in ms. Written is
cumulative MiB. Save includes the whole periodic call. Read is the entire seek through
delivery. Overlap is only its intersection with the flush. Wake is the extra read
requested at flush entry.

| Trial | Written | Save | Flush | Read | Overlap | Wake |
|---|---:|---:|---:|---:|---:|---:|
| Large 1 | 1649.19 | 20.09 | 14.70 | 17.90 | 14.70 | 17.90 |
| Large 1 | 3242.80 | 22.51 | 16.20 | 19.90 | 16.20 | 3.17 |
| Large 2 | 1648.00 | 17.57 | 13.94 | 17.79 | 13.93 | 17.79 |
| Large 2 | 3243.83 | 17.08 | 13.15 | 17.51 | 13.15 | 17.51 |
| Small | 706.39 | 840.89 | 834.95 | 842.80 | 834.95 | 842.80 |
| Small | 1415.00 | 714.03 | 708.16 | 715.08 | 708.15 | 715.08 |

For each `flush = [a,b,w]` with `0 < w < planned_bytes`, intersect all `read` intervals
from field 1 to field 3 with `[a,b]`. Match wake by field 4 equal to `w`. In Large 1
at the second checkpoint a regular read spanned the flush. The woken read came later.
Using only the wake would understate the stall. The player rotated through 16 verified
pieces per trial, using file-local seeks and checking every word at its global offset.

## Batch order

The [writer](../../bench/network/throughput/checkpoint/writer.rs) counts successful bytes
per file, carrying remainders across foreground flushes like [the pin](../../adapters/ito-fs/src/pin.rs).
Each `batch` pair records total written bytes and the one-based file ID. Count adjacent
ID changes, excluding the initial open. On this revision a different file requires
the [one-slot worker](../../adapters/ito-fs/src/write_handle/writeback.rs) to replace
its cached handle. This infers switches from the code path without tracing kernel events.

Both large trials reached 128 batches per file. All four files appear before, between
and after the two running saves. Within those three intervals Large 1 changed files
161, 151 and 82 times, Large 2 changed 154, 149 and 86 times. Counting across interval
boundaries gives 396 and 391 changes respectively, out of 511 opportunities.

The 256 files of 7 MiB never reached the 8 MiB threshold individually. The first
two flushes followed 706.39 and 708.61 MiB of new logical writes. This does not
measure OS dirty pages. The two stalls include the entire owner flush, with both
per-file checks and synchronization. The trace cannot separate their costs.
The player read from four files in each large transfer and 16 files in the small
one. Different rates, total sizes and file counts preclude attributing the whole
difference to a single factor. A slower volume remains untested.

## Transfer and retirement

Use the [instrumented clocks](windows-engine-writeback.md#playback). Queries and regular reads
include any that overlapped a running flush. Completion and retirement are separate.
All durations except elapsed seconds are ms.

| Trial | s | MiB/s | Regular reads | p50 / p95 / max | Max query | Completion flush | Detach | Close |
|---|---:|---:|---:|---|---:|---:|---:|---:|
| Large 1 | 75.35 | 54.36 | 693 | 3.20 / 5.26 / 19.90 | 7.75 | 15.59 | 6.09 | 4.04 |
| Large 2 | 75.40 | 54.32 | 692 | 3.16 / 5.14 / 6.91 | 7.55 | 11.67 | 5.37 | 4.58 |
| Small | 77.47 | 23.13 | 675 | 2.91 / 4.61 / 8.44 | 790.46 | 625.20 | 320.35 | 10.74 |

## Receipts

SHA-256 of the three JSON records per trial in stdout order, one LF after each.
The full records accompany the pull request. No raw trace is stored in the tree.

- Large 1 `8182eaad04c070827b44ca5702766c3a0d6e95417f01a42213b959c1a1b0dd02`
- Large 2 `9b2a294b3b8067bb7b46dcdec970d6e1c43657b4c0ec3e2311f0e9119bf90b8a`
- Small `420d0646c98e81490b59138ac089a480ee0154de571d103c5b486060dda14b08`
