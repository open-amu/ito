# Windows network diagnostics

2026-12-26 UTC, [Windows candidate](windows-host.md#environment), ordinary user, AC power, NTFS, no concurrent builds or
cache purge. VS 2022 MSVC 14.44.35207, CMake 3.31.6-msvc6, Rust 1.99.1, uv Python 3.13.18. Ran the
[three diagnostics](../../docs/guides/performance-testing.md#同一提交的网络对照) in order at `3c09ce8`, then repeated only throughput at `1ba7a07`. Each Release build
checked 231 commands and traced 191 objects with the Cargo bridge and a separate static peer. [Earlier measurements](https://github.com/open-amu/ito/blob/35dbf2f5159cc018f30c2c6e6b0983470c436a8b/.agent/evidence/windows-benchmarks.md) at `3d12321` used
the same host and protocol. The runs were not interleaved between revisions. Compare within-machine
ratios with the [Mac results](mac-windows-ratios.md). No reference admission or [threshold](../decisions/throughput-claims.md) here.

## Why 16 KiB failed

A 64 MiB file has 4,096 pieces at 16 KiB. At `75e2c83` even with uploads off it took 50.78 s at a 16
MiB/s cap, 1.26 MiB/s or 12.7 times the ideal 4 s. The 12.4 ms per piece is the total time divided by
4,096. It includes all work. A second off run at `3d12321` took 46.49 s. The seed arm failed the
[overlap assertion](../../bench/network/playback/transfer.rs) on both builds. A separate trace found two pending uploads, no rejected requests, one
16 KiB upload read requested, 4,064 throttles and zero payload sent.

The pinned [Windows default](https://github.com/arvidn/libtorrent/blob/0a49da5d07a961b8f3e423a3a2ca83517ad8b37d/src/settings_pack.cpp#L121-L125) sets
[a flush flag on each hash](https://github.com/arvidn/libtorrent/blob/0a49da5d07a961b8f3e423a3a2ca83517ad8b37d/src/torrent.cpp#L11645-L11654).
The upstream [mapped file path](https://github.com/arvidn/libtorrent/blob/0a49da5d07a961b8f3e423a3a2ca83517ad8b37d/src/mmap.cpp#L310-L315)
can request [range writeback](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-flushviewoffile).
Ito's [hash job](../../native/ito-lt-sys/cpp/disk/transfer.cpp) instead waited for a
[synchronous flush and audit](../../adapters/ito-fs/src/write_handle.rs) of every selected file and the base files.
[Repeated file flushes](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers) can stall that worker.
New writes and hashes pass waiting uploads in the [queue](../../native/ito-lt-sys/cpp/disk/jobs.cpp).

The maintainer's [Mac controls](https://github.com/open-amu/ito/pull/64#pullrequestreview-6512379679) at `35dbf2f` reproduced zero overlap and 4,064 throttles with a fixed
12.4 ms delay. Disabling overtaking restored overlap but left the download at 60.9 s. With an 8 ms delay
on the Windows default, explicitly choosing `enable_os_cache` reduced 40.0 s to 4.1 s and restored 6.1 MB
of overlap. Ito now [pins that mode](../map/native-bridge.md#when-writes-reach-storage). Explicit fences and queue order are unchanged. A slow disk may
still starve uploads. The runner reports the first failure and stops on all hosts.

## Foreground reads

The in-memory `contention` probe checked 6,060 trials across 72 conditions. Below, each cell divides the
[last callback delay](../../native/ito-lt-sys/probe/contention/sample.hpp) with 32 cold uploads by the delay without uploads. Each arm has 100 trials. Cells
show p50 / p95. This probe does not measure file writeback.

| Piece | Read one piece | Read two pieces |
|---|---|---|
| 16 KiB | 0.312 / 0.241 | 0.353 / 0.441 |
| 1 MiB | 1.069 / 0.919 | 1.255 / 0.823 |
| 4 MiB | 0.989 / 1.026 | 0.983 / 1.002 |

## Transfer

At `1ba7a07` the [peers](../map/tests-and-tools.md#tools) and Ito all used `enable_os_cache`. The [prior run](https://github.com/open-amu/ito/blob/e8eb78afd38bdd0bba0dcd97a3c68b8ae80db45b/.agent/evidence/windows-benchmarks.md#transfer) at `3c09ce8` left the bare driver
and receivers on Windows write-through. Its ratios include that difference and are excluded here.

Encrypted v1 loopback TCP, uncapped source, 512 MiB/s candidate cap each way. Two controls verified
and served 64 MiB without a host pump. Three pairs per width alternated the first candidate, bare first.
All 14 transfers passed SHA-256 and byte comparison through EOF. Rates include payload startup.

| Piece | Phase | Bare / Ito (MiB/s) | Ito / bare | Paired range |
|---|---|---|---|---|
| 1 MiB | Download | 74.60 / 126.18 | 1.691 | 1.539–1.775 |
| 1 MiB | Seed | 62.46 / 91.54 | 1.466 | 1.375–5.920 |
| 4 MiB | Download | 79.29 / 143.75 | 1.813 | 1.602–1.866 |
| 4 MiB | Seed | 60.80 / 82.01 | 1.349 | 1.069–1.818 |

**Do not use these ratios.** The bare driver waited for its [first bandwidth credit](mac-windows-ratios.md#transfer), Ito did not. The range
spans three pairs. The third 1 MiB seed pair took 1,437 ms bare and 243 ms managed.

[Process counters](../../bench/file_io/counters.py) include candidate startup, teardown and both directions. Each row covers 384 MiB
transferred, 192 MiB stored. The [write count](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-io_counters) includes pipes. Bare counts were smaller than the payload.
It cannot estimate device traffic.

| Piece | Candidate | CPU seconds/GiB transferred | Process write bytes |
|---|---|---|---|
| 1 MiB | bare | 11.67 | 198 |
| 1 MiB | Ito | 17.62 | 205,903,876 |
| 4 MiB | bare | 11.79 | 200 |
| 4 MiB | Ito | 21.83 | 205,903,876 |

## Playback

The original 16 MiB/s download and 4 MiB/s upload limits and the overlap assertion stayed in place. The
16 KiB seed arm spent 0.71 s under throttle over 2,226 indications, down from about 51 s in the earlier
trace. The off arm spent 0.82 s under throttle despite 3,717 indications.

| Piece | Off (s) | Off (MiB/s) | Seed (s) | Seed (MiB/s) | Sent before completion (bytes) |
|---|---|---|---|---|---|
| 16 KiB | 4.054 | 15.787 | 4.026 | 15.898 | 8,404,992 |
| 1 MiB | 4.022 | 15.912 | 4.052 | 15.793 | 8,699,904 |
| 4 MiB | 4.033 | 15.870 | 4.099 | 15.613 | 8,669,386 |

[Reads](../../bench/network/playback/main.rs) started after download at `3c09ce8`, with the receiver still on write-through. Each [pattern](../../bench/network/playback/playback.rs)
and ticket position had 100 timed reads per arm and one excluded control. Seed had 1–32 pending
uploads, off had zero. All 48 summaries matched 4,800 samples. The 1 MiB seed arm ran first.
Cells show nearest-rank p50 / p95 in µs or the corresponding seed/off ratio. No p99 inference.

| Piece | Pattern | First off | First seed | Ratio | Second off | Second seed | Ratio |
|---|---|---|---|---|---|---|---|
| 16 KiB | Cold | 149.1 / 295.1 | 365.9 / 789.6 | 2.454 / 2.676 | 133.6 / 232.1 | 343.6 / 586.2 | 2.572 / 2.526 |
| 16 KiB | Same | 148.6 / 304.4 | 394.0 / 678.6 | 2.651 / 2.229 | 127.6 / 198.6 | 351.6 / 645.2 | 2.755 / 3.249 |
| 16 KiB | Cross | 248.7 / 448.5 | 638.5 / 1069.1 | 2.567 / 2.384 | 201.7 / 414.9 | 651.0 / 1289.6 | 3.228 / 3.108 |
| 16 KiB | Resident | 3.8 / 13.8 | 13.3 / 46.3 | 3.500 / 3.355 | 3.5 / 13.5 | 13.7 / 44.2 | 3.914 / 3.274 |
| 1 MiB | Cold | 2344.2 / 2954.3 | 2913.2 / 3865.8 | 1.243 / 1.309 | 1966.1 / 2331.9 | 3034.1 / 4379.1 | 1.543 / 1.878 |
| 1 MiB | Same | 1785.2 / 2204.6 | 3272.8 / 4171.5 | 1.833 / 1.892 | 1766.5 / 2281.8 | 2804.8 / 3969.5 | 1.588 / 1.740 |
| 1 MiB | Cross | 3440.5 / 4402.0 | 5103.6 / 6168.4 | 1.483 / 1.401 | 4008.5 / 4868.6 | 5230.7 / 6515.1 | 1.305 / 1.338 |
| 1 MiB | Resident | 7.2 / 41.1 | 43.5 / 73.8 | 6.042 / 1.796 | 4.2 / 40.0 | 16.8 / 45.1 | 4.000 / 1.127 |
| 4 MiB | Cold | 7785.0 / 8759.9 | 9019.7 / 11145.6 | 1.159 / 1.272 | 8221.4 / 9449.3 | 11806.2 / 13422.1 | 1.436 / 1.420 |
| 4 MiB | Same | 7915.4 / 9086.5 | 9743.0 / 12716.6 | 1.231 / 1.400 | 8249.4 / 9250.6 | 9696.8 / 13494.3 | 1.175 / 1.459 |
| 4 MiB | Cross | 15781.9 / 17476.3 | 17729.2 / 20997.2 | 1.123 / 1.201 | 15970.9 / 17610.2 | 18908.4 / 22359.8 | 1.184 / 1.270 |
| 4 MiB | Resident | 39.0 / 49.3 | 45.2 / 73.4 | 1.159 / 1.489 | 10.8 / 42.2 | 22.3 / 52.6 | 2.065 / 1.246 |

## One 4 GiB download

A temporary supervisor used the audited [window source](../../native/ito-lt-sys/probe/throughput/window.cpp) and [managed candidate](../../bench/network/throughput/window.rs). One uncapped source
generated a v1 file on demand. Plaintext loopback TCP, 1 MiB pieces, 512 MiB/s candidate cap, no upload
sink. Sample verified possession from `go` every 250 ms, then every 25 ms for the last 256 MiB.
Interpolate GiB boundaries between adjacent samples using actual reply times. Count the entire last
interval. These rates do not measure physical disk traffic.

| Interval | First GiB | Second GiB | Third GiB | Last GiB | All 4 GiB |
|---|---|---|---|---|---|
| MiB/s | 132.64 | 167.14 | 161.48 | 148.21 | 151.16 |

154 samples spanned 27.097 s. The last GiB was 9.8% below the middle 2 GiB (164.26 MiB/s). The last 2 MiB
spanned 465 ms including a 443 ms sample round trip. The preceding 1,022 MiB of that quarter averaged
158.61 MiB/s. The first sample took 688 ms. This run never requested a periodic checkpoint or timed
individual flushes. The sample delay alone cannot identify what blocked the owner thread.

The supervisor used the standard `window` protocol with a 180 s deadline. Generate the fixture, connect
one idle source, issue `go`, then poll `sample` and `stats` until full possession. Check `sent` and retire
the source before `complete`. Retire the candidate, then verify its sole payload.

The source sent exactly 4 GiB with zero reverse traffic. The engine reported all pieces verified. After
retirement a full SHA-256 readback matched the source in 2.78 s. The candidate used 7.14 CPU seconds/GiB
and reported 4,296,536,758 process write bytes. Trial directories were removed.

## Write budget and digests

Before the engine fix the linked runs used 9,024 MiB. At `3c09ce8` the charge was 9,664 MiB of 20 GiB.
Throughput used 2,688 MiB. Playback used 768 MiB plus 30 complete and three interrupted receivers
at 64 MiB each. The long download stored 4,096 MiB. The `1ba7a07` rerun used 2,688 MiB of a separate
3 GiB budget. Builds, metadata and temporary profiles are outside the payload charge.

The first two probes passed with cached Ninja 1.13.2. A log format mismatch with VS Ninja 1.12.1
stopped the first playback build before transfer. Playback, the long run and the throughput rerun
passed the unchanged object audit using a fresh VS Ninja tree.

SHA-256 of the raw contention CSV, JSON lines in stdout order with one LF each, and the payload.

- Contention `948b2f066b13af83b25921deb7a965a9917e02434b844803beff21c6509bd1e0`
- Throughput `1ba7a07` `aec6940c24afe72d32e0fcf58a819087c9dce0f87962204479ea674ca5505fa9`
- Throughput `3c09ce8` `3262383113dcf1645835104f648d847f6d1d5fdb3fc3435e6fabc499ee644a37`
- Playback `94e0d86fd4ebf4d307b2917bf21a05f7e2ff84f16955550d2888fecf6e215ca2`
- Long download `f6a8938f68b8e0ea882c82ca5ad864c6f67d4f9d199e3a422270031a1ac52069`
- Payload `6693785bb3b0a58ec73c6fa99d85a41ded31cf6a1d25bf9dc2615f7b68d991df`
