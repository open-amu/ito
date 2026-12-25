# Download throughput and macOS writeback

All numbers are from an Apple M5 Pro with 24 GiB, macOS 27.3.1, four loopback sources, 1 MiB v1 pieces.
They are diagnostics. The judged comparison, 95% of the bare driver, has not been run, see
[throughput-claims](../decisions/throughput-claims.md).

## Against the bare driver, without a disk

RAM disk, 1.5 GiB per arm, 2026-12-25.

| | Bare | Ito |
|---|---:|---:|
| MiB/s, two rounds | 1092.80, 1091.51 | 1065.11, 1066.90 |
| CPU seconds per GiB | 2.84, 2.72 | 1.02, 1.02 |

97.6% of the bare driver at about a third of its CPU cost. Each run lasted 1.4 seconds. 80% of the session
rate cap is 1,092.27 MiB/s: one of the four runs, the first bare one, passed it as a whole, and all four
passed it over their last 512 MiB. The result says nothing about higher rates or a sustained load.

## On the internal disk

| | MiB/s |
|---|---:|
| Before batched writeback | 654.04 |
| After, commit `476c38e` | 1000.10 |

One run each, last three of six seconds, taken with different sampling. The second is close to its limit of
1,024 MiB/s and costs 0.93 CPU seconds per GiB.

- Without it, throughput fell after about 2 GiB of scattered dirty regions. Positioned writes then took
  about 65% of the time per MiB.
- `F_FLUSH_DATA` starts writeback after at least four writes (three if all are at most 16 KiB) that span
  128 MiB or more. It is a request, not a durability promise.
- Writer probe: writing and reading back a whole piece 715.62 to 152.19 µs, closing 171.30 to 29.14 ms.
- Cost: a phase of scattered 16 KiB writes got 20.1% slower. The lower threshold for small writes cut its
  p95 by 26.5%.
- Smaller batches did not improve playback under load and cost more CPU. They were rejected.

Enabled on macOS only. iOS is not measured and not enabled.

## What limits a download

One serial native worker writes and hashes. The network side is throttled at 64 queued write and hash
jobs. With files that fit in memory the test cap is reached first, so a second hash thread was not
justified, see [one-disk-worker](../decisions/one-disk-worker.md).

Code: [os/unix/transfer/writeback.rs](../../adapters/ito-fs/src/os/unix/transfer/writeback.rs),
[disk/jobs.cpp](../../native/ito-lt-sys/cpp/disk/jobs.cpp). Hashing: [hashing](hashing.md).
