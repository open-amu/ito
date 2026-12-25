# Playback latency

How long a player waits for the first byte and for a seek, compared with a bare libtorrent
driver that hashes the piece as well. Target: p95 at most 10% above the bare driver.

## Judged run, before authorization reuse

Commit `93f5a9d`, 2026-12-25, Apple M5 Pro with 24 GiB, macOS 27.3.1, internal APFS volume, v1
torrents, page cache hot, eight pieces per size, 24 valid pairs in AB and BA order, 100 cycles per
arm. Command: `./tools/check.sh network playback --hot-v1 run`.

| Piece | Read | Bare p95 µs | Ito p95 µs | Ratio [interval] | Verdict |
|---|---|---:|---:|---|---|
| 16 KiB | first | 87.96 | 159.56 | 1.814 [1.671–1.998] | recorded only |
| 16 KiB | seek | 84.42 | 155.46 | 1.842 [1.735–2.015] | recorded only |
| 1 MiB | first | 781.56 | 833.27 | 1.066 [1.034–1.093] | pass |
| 1 MiB | seek | 738.75 | 757.25 | 1.025 [0.949–1.042] | pass |
| 4 MiB | first | 1890.69 | 1991.06 | 1.053 [0.995–1.102] | undecided |
| 4 MiB | seek | 1895.77 | 1981.63 | 1.045 [0.952–1.067] | pass |

No wrong byte and no delivery after a revocation. Budgeted writes: 780.48 MiB. The digest list of the
80 raw files has SHA-256 `914eb3ab6bbca9cd192783cc97726906d077f245026b0e2aa8cd1d2b53bc54e1`.

16 KiB is not judged: the piece costs less to hash than one authorization check, so the ratio
measures fixed cost. In absolute terms it is about 70 µs.

## Diagnosis after authorization reuse

"Before" is commit `ffec0d0`, "After" is `76f0114`, which added the reuse. Same machine, 100 cycles per arm, six groups for 16 KiB and two for
1 MiB. It explains the change and does not replace the judged run.

| Piece | Read | Bare | Before | After |
|---|---|---:|---:|---:|
| 16 KiB | first | 88.02 | 168.94 | 107.85 |
| 16 KiB | seek | 86.08 | 172.46 | 106.27 |
| 1 MiB | first | 681.71 | 816.90 | 801.79 |
| 1 MiB | seek | 677.21 | 743.81 | 722.08 |

p95 in µs. There is no judged run after this change.

## What the remaining time is

- Reads go through libtorrent's own read path and back into the managed disk, then the piece is
  hashed. That cost is shared with the bare driver.
- Ito adds the grant check before and after each delivery and two thread handovers.

## Not covered

Cold cache, playback during a saturated download, v2 and hybrid torrents under the judged rules, long
sessions, and any other machine. Related: [no-direct-reads](../decisions/no-direct-reads.md),
[playback-decision-reuse](../decisions/playback-decision-reuse.md).
