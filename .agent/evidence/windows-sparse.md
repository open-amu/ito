# NTFS allocation on a distant write

On 2026-12-26 UTC, the [Windows candidate](windows-host.md#environment) allocated the whole gap
on every ordinary write. Keep sparse creation for new payloads and boundaries. This experiment
does not establish why an earlier [progress query](windows-checkpoints.md) took 499 ms.

## Allocation

An isolated copy of `d34d66a`, Release x64 MSVC, ordinary user on AC, local NTFS with 4 KiB
clusters. Defender real-time protection stayed on. No cache purge or concurrent builds.
For each sample create a private root and a fresh boundary as the only member of a new group.
Use ordinary creation (A) or set [FSCTL_SET_SPARSE](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_set_sparse)
on the creation handle before installing the stamp (B). No preallocation or reuse.

Time one `write_boundary_at` of 16 KiB filled with `0x5a` at 3 GiB and the next owner `flush`
separately. Both include their usual audits. Query [FileCompressionInfo](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fsa/484bc722-6440-49a0-982a-9ba27cddf513)
on the data stream after flushing. Check the flag, length, zeros at the beginning, middle and
end of the gap, and the written block. Close the group and remove each fixture before the next.
The [allocation test](../../adapters/ito-winfs-sys/src/open/tests/sparse.rs) checks the same offset.

| Order | Write (ms) | Flush (ms) | Bytes allocated |
|---|---:|---:|---:|
| A | 942.034 | 155.099 | 3,221,241,856 |
| B | 0.851 | 5.654 | 65,536 |
| B | 0.702 | 5.646 | 65,536 |
| A | 931.519 | 157.160 | 3,221,241,856 |
| A | 935.211 | 158.535 | 3,221,241,856 |
| B | 0.843 | 7.946 | 65,536 |

Either an A write over 50 ms or allocation of at least 95% of the gap qualified the change.
Every pair met both conditions. Nearest-rank write p50/p95 was 935.211/942.034 ms for A and
0.843/0.851 ms for B. Flush p50/p95 was 157.160/158.535 and 5.654/7.946 ms respectively.
Three pairs cannot estimate a population tail. The 10 GiB allowance covered three possible
3 GiB fills and six 16 KiB writes. Allocation does not measure physical write traffic.
SHA-256 of LF lines `FAR arm write_ns flush_ns allocated_bytes` in run order
`eb897cfebed3800eed8ee8b87f344d4e986c312a3abac34b445537e21a206b98`.

## Transfer

At `e16d70b`, run `python -X utf8 -B tools/check.py native --release` followed by
`python -X utf8 -B tools/check.py network throughput`. The [same comparison](windows-benchmarks.md#transfer)
passed both controls and all 12 timed transfers. Ratios divide the median Ito rate by the
median bare rate. Ranges cover the three paired ratios. Latencies are nearest-rank p50/p95
in ms. Neither download ratio reached 0.85. This rerun cannot isolate the effect on throughput
from variation between sessions.

| Piece MiB | Phase | Bare / Ito MiB/s | Ratio | Range | Bare ms | Ito ms |
|---|---|---|---:|---|---|---|
| 1 | Download | 241.38 / 134.36 | 0.557 | 0.528–0.564 | 265 / 275 | 476 / 521 |
| 1 | Seed | 154.72 / 244.14 | 1.578 | 1.483–1.658 | 414 / 431 | 262 / 290 |
| 4 | Download | 225.23 / 145.93 | 0.648 | 0.609–0.648 | 284 / 288 | 439 / 458 |
| 4 | Seed | 157.03 / 239.05 | 1.522 | 1.443–1.543 | 408 / 409 | 268 / 275 |

Process counters include both directions, setup, pipes and teardown. Each row covers 384 MiB
transferred per candidate. Write bytes are process accounting, not disk traffic.

| Piece MiB | CPU s/GiB bare / Ito | Write bytes bare / Ito |
|---|---|---|
| 1 | 9.38 / 15.50 | 197 / 205,903,878 |
| 4 | 10.17 / 15.13 | 195 / 205,903,877 |

Logical payload including sources and sinks was 2,688 MiB of 3 GiB. SHA-256 of the 19 JSON
lines in stdout order with one LF each
`fc577ddbbf016b50d55abe21481c6862e05abe227f5939ea8c47ad6fc90aef45`.

## Playback at running checkpoints

On the same build, `python -X utf8 -B tools/check.py network throughput --checkpoints` ran
the [same 4 GiB diagnostic](windows-checkpoints.md#method) once with a 56 MiB/s cap.
The source, 4,096 pieces and final payload matched. Transfer took 75.477 s at 54.27 MiB/s.
The 660 regular reads took 4.07/13.94 ms at p50/p95 and 21.35 ms at maximum. The extra
reads below deliberately collided with the flush. Poll overlap counts only time inside
the flush. The host and player still spun while waiting.

| Operation | Verified pieces | Owner flush ms | Save ms | Extra read ms | Poll overlap ms |
|---|---:|---:|---:|---:|---:|
| Checkpoint 2 | 1,626 | 6.21 | 11.90 | 10.14 | 6.17 |
| Checkpoint 3 | 3,243 | 7.33 | 13.30 | 12.43 | 7.31 |
| Completion | 4,096 | 10.55 | | 14.14 | 10.54 |

The first and last of 466 progress queries took 0.08 and 1.26 ms. These flushes were much
shorter than in the [previous session](windows-checkpoints.md#repeat-after-the-writeback-experiment).
The [interleaved comparison](windows-audit-open.md#playback-at-running-checkpoints) showed
that the short flushes depended on the temporary audit handle requesting data access.
They disappeared when the audit stopped requesting it. Why this happens remains unknown.
These runs do not bound playback delays. CPU cost including
the spin loops was 23.69 s/GiB with 4,296,574,408 process write bytes. The transfer consumed
its 4 GiB logical budget. No transfer was retried. Budgets exclude builds and metadata.
SHA-256 of the three LF-terminated JSON records in stdout order
`047fd2a70b7260cf3c3f9189c7fb7f161ce6d64568c89e8309464b032de51d17`.
