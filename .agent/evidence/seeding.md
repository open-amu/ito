# Seeding throughput

Diagnostics on an Apple M5 Pro with 24 GiB, macOS 27.3.1, loopback, 2026-12-24, 1 MiB v1 pieces unless
stated. Every uploaded piece is read back and hashed before the first block leaves.

| Change | Commit | Effect |
|---|---|---|
| Send at the existing watermark from the start | `24f0fdc` | Hot 219 → 313 MiB/s (+42.9%), cold +20.2% |
| Verified cache hits skip the disk worker | `d00b673` | Worker jobs 4,096 → 128, CPU per GiB −4.8%, throughput −0.5% |
| Several verified pieces in the cache | `8f435e9` | 2, 4, 8 receivers: 56, 49, 57 → 433, 458, 421 MiB/s |
| Prefetch one piece from accepted requests | `e6d08ec` | Cold 297 → 423, hot rounds 1 and 5 323 → 421, all rounds 269 → 278 MiB/s, CPU per GiB +4.2% |

Memory: the peak rose from 11.9 to 39.0 MiB with the larger cache. Each session caches at most 16 MiB
and 16 entries, so at most 128 MiB for eight sessions.

## Reading these numbers

- Short runs that gave 93% and 76% of the bare driver are unreliable. The start phase differs between the
  two arms. Do not quote them.
- When a run uses up its quota, libtorrent's limiter waits for the next refill. That showed as one stalled round
  of 300 to 460 ms, which is why the average over all rounds gained little from prefetching. Leave headroom above the expected rate on both sides.
- Rates per session are capped at two thirds of the largest value (`bdab2e4`), and an idle bandwidth channel
  is credited once (`69bf16a`), because the limiter could overflow or start without credit.
- There is no judged comparison and no long seeding run yet.

Code: [disk/upload.cpp](../../native/ito-lt-sys/cpp/disk/upload.cpp),
[disk/upload_cache.hpp](../../native/ito-lt-sys/cpp/disk/upload_cache.hpp),
[torrent/preload.hpp](../../native/ito-lt-sys/cpp/torrent/preload.hpp).
