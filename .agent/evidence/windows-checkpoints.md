# Windows playback during running checkpoints

On 2026-12-26 UTC, local `a93b5a5`, two running checkpoints occupied the file owner for about 0.43 s
each in a 4 GiB loopback download. A playback request issued during either flush waited for nearly
the whole interval. This measures the cost of a collision. It does not estimate how often a user
will experience one.

## Method

The measured tool and tests are preserved at `18c4a7b`. The data predates the peer startup change.
One [Windows candidate](windows-host.md#environment), ordinary user, local NTFS, AC power, no concurrent
build or cache purge. VS 2022 MSVC 14.44.35207 Release, CMake 3.31.6-msvc6, Ninja 1.12.1,
Rust 1.99.1 and uv Python 3.13.18. The [command](../../docs/guides/performance-testing.md#windows-下载中的检查点和播放)
was `python -X utf8 -B tools/check.py network throughput --checkpoints`. The build checked
231 commands and traced 191 native objects. The NTFS directory flush test passed before transfer.

One plaintext TCP source generated the [same v1 payload](windows-benchmarks.md#one-4-gib-download)
on demand. 1 MiB pieces, no upload receiver. A 56 MiB/s download limit allowed two full 30 s
cooldowns. The host spun on `pump` and [called periodic](../../bench/network/throughput/checkpoint.rs)
before starting and after each returned delay. Each record matched SQLite on readback. The binding
stayed unpaused. The [writer](../../bench/network/throughput/checkpoint/writer.rs) timed the call
that [ManagedDisk](../../drivers/ito-libtorrent/src/disk.rs) delegates to the original handle.
It includes the file group audit. These intervals cannot isolate hardware latency.

The [player](../../bench/network/throughput/checkpoint/playback.rs) sought 64 KiB across 16 early
verified pieces, rehashed a full piece through the driver and checked every delivered byte. It
reopened its reader every 17 s. After each read it waited up to 100 ms. A separate wakeup at
each nonempty flush requested an extra read without blocking the writer. A third thread sampled
possession 250 ms after each reply, falling to 25 ms for the last 256 MiB. All three used one
monotonic clock. After `Waiting` the player polled again immediately. Neither loop used the
[host wait hint](../decisions/hosts-wait.md). Spinning costs CPU and may make regular reads
look faster. A read that needs the busy owner still has to wait. There was no simulated delay.

## Results

The initial empty record was serial 1. Serials 2 and 3 contained 1,566 and 3,214 verified pieces.
Time zero is the transfer grant. The save column includes the full periodic call, excluding the
independent SQLite check. Written MiB are cumulative successful payload writes at the flush.

| Operation | Start (s) | Written MiB | Writer time (ms) | Save (ms) |
|---|---:|---:|---:|---:|
| Setup | −0.0639 | 0 | 14.16 | |
| Empty checkpoint | −0.0096 | 0 | 5.06 | 9.67 |
| Running checkpoint 2 | 30.0004 | 1,566.56 | 439.97 | 445.52 |
| Running checkpoint 3 | 60.4458 | 3,214.72 | 428.55 | 434.19 |
| Completion | 76.4333 | 4,096 | 333.37 | |
| Detach payloads | 76.8944 | 4,096 | 1.64 | |
| Close base files | 76.8961 | 4,096 | 8.00 | |

The last two rows include handle retirement. Each of the other five rows times one explicit group
flush. There was no intervening per-piece flush.

With busy polling the 666 regular reads took 3.60 ms at p50, 12.87 ms at p95 and 47.01 ms at maximum. None overlapped
a flush. All three extra reads did. Read time runs from seek through delivery. Poll overlap starts
after seek returned. The last two columns measure the independent progress query and its overlap.

| Flush | Extra read (ms) | Poll overlap (ms) | Query (ms) | Query overlap (ms) |
|---|---:|---:|---:|---:|
| Running checkpoint 2 | 445.99 | 439.94 | 264.34 | 263.15 |
| Running checkpoint 3 | 441.71 | 428.54 | 267.04 | 265.36 |
| Completion | 336.40 | 333.32 | 327.74 | 327.41 |

The final query began 5.96 ms into the completion flush. It returned 0.33 ms after the flush ended.
Both use the [same owner](../map/driver.md#threads-of-one-registration). This explains the final
wait here and is consistent with the earlier 443 ms reply. The old run had no flush timestamps,
a higher cap, no periodic caller and no player. Its exact cause remains unproven. The longest query
here was the first (499.36 ms), with no flush overlap. Its cause remains unexplained. At this
revision Windows created ordinary files. A first write far past EOF might stall the owner
while NTFS fills the gap. This trace did not measure offsets or allocated space.

## Integrity and scope

462 samples, 76.767 s to first full possession, 53.36 MiB/s, 23.80 candidate CPU seconds/GiB
including the spinning host and player, and
4,296,574,309 process write bytes including pipes. The source sent exactly 4 GiB with zero reverse
payload. All 4,096 pieces verified. The writer closed, all claims were released and a full independent
readback matched the source. One attempt charged 4 GiB against an 8 GiB logical payload budget.
Temporary files were removed. No power-loss or reference performance claim.

- SHA-256 of the three JSON records in stdout order, one LF each, excluding build lines:
  `c1dd7d30a58c5c1edf72a898e6768d6dbf684832666d33a29635f7ab9716585c`
- Payload SHA-256 `6693785bb3b0a58ec73c6fa99d85a41ded31cf6a1d25bf9dc2615f7b68d991df`

## Repeat after the writeback experiment

On the same candidate on 2026-12-26 UTC at `2af7310` the same command used the new peer
startup credit. The [three-way experiment](windows-writeback.md) did not qualify a change to
the writer. This run checks reproducibility with the original Windows writer. It cannot
measure either rejected strategy inside the engine.

| Flush | Verified pieces | Writer time (ms) | Save (ms) | Extra read (ms) | Poll overlap (ms) |
|---|---:|---:|---:|---:|---:|
| Running checkpoint 2 | 1,568 | 426.08 | 431.82 | 438.97 | 426.06 |
| Running checkpoint 3 | 3,216 | 354.57 | 359.54 | 366.09 | 354.56 |
| Completion | 4,096 | 289.50 | | 292.88 | 289.34 |

Both forced collisions exceeded the 50 ms playback target. With the same busy polling,
the 658 regular reads took 3.23 ms
at p50, 12.82 ms at p95 and 44.20 ms at maximum. Of 442 progress queries the last waited
265.61 ms, including 264.96 ms during the completion flush.

All 4,096 pieces and the same payload digest verified. One 4 GiB transfer charged to a
separate 4 GiB budget. 76.471 s, 53.56 MiB/s, 24.39 candidate CPU seconds/GiB including
the spinning loops, and
4,296,573,266 process write bytes. SHA-256 of the three records in the same encoding
`aec666af545730488896efdc93e80f68707265fa0f1f4ec309764e06d96f3b99`.
