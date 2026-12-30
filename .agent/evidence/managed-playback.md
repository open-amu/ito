# Managed playback during an isolated download

2026-12-30 UTC, `d85982fd`, `./tools/check.sh network capacity --profile playback`.
Linux 7.3.7 arm64 VM, Apple M5 Pro, Btrfs, optimized static build, uv Python 3.11.16.
Only loopback, one independent plain TCP peer. No injected delay, FAST extension,
loss or cache purge. Fresh profiles with identical 32 MiB v1 files generated in memory.

## First read and seek

The largest waits came with 4 MiB pieces. Changing where a player will seek later
cannot explain different first waits. The two players do the same thing through the
first four reads. These are small samples under a single rate and picker.

| Piece | Player | First ms | Seek ms | Later sequential ms |
|---|---|---|---|---|
| 256 KiB | Linear | 659.35 / 693.14 | — | 74.56 / 159.39 |
| 256 KiB | Seek | 683.09 / 750.86 | 74.60 / 99.24 | 74.57 / 99.83 |
| 1 MiB | Linear | 2678.14 / 2742.57 | — | 4.83 / 298.17 |
| 1 MiB | Seek | 1422.92 / 2688.10 | 298.27 / 1414.33 | 4.74 / 29.83 |
| 4 MiB | Linear | 3240.45 / 5182.76 | — | 15.61 / 17.06 |
| 4 MiB | Seek | 5097.95 / 5277.29 | 16.47 / 3555.16 | 15.75 / 17.16 |

Nearest-rank p50 / p95. Per row, six first reads, 18 seeks where applicable, and
138 or 120 later sequential reads. The p95 of first and seek samples is the maximum.
A seek can land on a held piece. The waits include authorization, rehashing and
copying into the application buffer. They exclude opening the reader, consumption and
the observer's independent byte comparison.

The [managed reader](../../bench/network/capacity/profile/download/playback.rs) made 24 calls
of 256 KiB per player, consuming each buffer for 100 ms from delivery. The seek player
jumped to 16, 4 and 28 MiB at calls 5, 9 and 13. All 864 deliveries matched.
Two cancellations ended each reader. A subsequent call left the destination intact.
Every profile shut down cleanly and the supervisor checked each persisted file byte for byte.

## Excess traffic and completion

D downloads without opening a reader. Six groups per size, one per permutation of
D, Linear and Seek. Values are medians of differences or ratios to **the same group's D**,
with observed minima and maxima. Neither predeclared diagnostic flag fired. Median added
payload stayed below 5% and no series had all six completion ratios above 1.10.

| Piece | Player | Extra KiB [range] | Extra / file | Sealed time / D [range] | Last HAVE / D [range] |
|---|---|---|---|---|---|
| 256 KiB | Linear | 264 [208–320] | 0.806% | 1.059 [1.000–1.118] | 1.008 [1.003–1.020] |
| 256 KiB | Seek | 272 [208–304] | 0.830% | 1.001 [1.000–1.118] | 1.007 [1.000–1.017] |
| 1 MiB | Linear | 64 [16–80] | 0.195% | 1.000 [0.895–1.119] | 0.999 [0.988–1.024] |
| 1 MiB | Seek | 56 [48–112] | 0.171% | 1.001 [0.896–1.116] | 1.000 [0.984–1.017] |
| 4 MiB | Linear | 16 [16–32] | 0.049% | 1.001 [0.999–1.116] | 1.003 [0.991–1.025] |
| 4 MiB | Seek | 24 [16–32] | 0.073% | 1.000 [1.000–1.116] | 1.001 [0.997–1.011] |

The [sender](../../bench/network/capacity/paced.py) held the first requested block until the
receiver started its clock. All first calls began within 0.340 ms. Every 16 KiB block
had to wait at least 3.90625 ms after the last send, even after a stall (4 MiB/s ceiling).
The shortest observed gap was 3.92314 ms. The sender recorded time, length, file offset and
request index for each reply. Only the committed block could survive a cancellation.

All 18 controls had 2,048 requests and exactly 32 MiB received. Across all 54 trials
93,598 replacement requests led to just 264 extra transmitted blocks (4.125 MiB).
The sender total matched the fresh writer's received payload in every trial. An early
completion with a stale traffic counter was insufficient. One peer and a single
committed block greatly limit the possible excess. The [three-supplier
workload](playback-cancels.md) asks a different question.

## Two completion clocks

| Piece | Arm | Sealed s | Last HAVE s | CPU s/GiB | Write GiB/GiB |
|---|---|---|---|---|---|
| 256 KiB | D | 8.541 / 8.545 | 8.421 / 8.518 | 18.88 | 1.004 |
| 256 KiB | Linear | 8.546 / 9.550 | 8.505 / 8.607 | 22.08 | 1.003 |
| 256 KiB | Seek | 8.545 / 9.550 | 8.494 / 8.605 | 21.92 | 1.003 |
| 1 MiB | D | 9.540 / 9.546 | 8.553 / 8.664 | 18.56 | 1.004 |
| 1 MiB | Linear | 9.546 / 9.553 | 8.575 / 8.607 | 23.84 | 1.003 |
| 1 MiB | Seek | 9.548 / 9.551 | 8.544 / 8.672 | 23.68 | 1.003 |
| 4 MiB | D | 9.544 / 9.550 | 8.577 / 8.692 | 18.40 | 1.005 |
| 4 MiB | Linear | 9.551 / 9.563 | 8.613 / 8.771 | 30.56 | 1.004 |
| 4 MiB | Seek | 9.548 / 9.553 | 8.591 / 8.757 | 31.84 | 1.004 |

Nearest-rank p50 / p95 from the payload gate. The client samples the first sealed
completion every 10 ms. Its time includes the [session observation
interval](../../crates/ito-profile/src/session/actions.rs) and sealing. The peer times
every piece's non-predictive HAVE through the return trip. The last arrived in
8.402–8.771 s while sealed completions clustered near 8.54 or 9.55 s. A single
observation interval can move the short ratio across 1.10. These data cannot establish
a slowdown, explain a particular deadline or decide a scheduling change.

CPU and Linux process write counters are medians per useful GiB for the receiver,
from opening the gate through the last sample and reader completion. They exclude
preparation, the peer and shutdown. No physical device or public network claim.
1,728 MiB of logical payload writes in the matrix, 192 MiB across two three-arm
preflights. Even reserving 512 MiB for earlier file fixtures stays inside the 3 GiB
budget. The source and final unit fixture generate the data in memory.

SHA-256 of the 54 JSON trial lines and summary in execution order, including LF,
excluding build output and dates:
`9353d47317e5e47a850e9b9811c4c23270a9255756bb90ad84ed6d231747cb43`.

## Resumption on isolated Linux

On the same VM and commit, `./tools/check.sh network wan --release --unshaped` ran the 25
plain cases. In the [x64 CI run](https://github.com/open-amu/ito/actions/runs/52789062023)
at `1f70d57c`, `./tools/check.sh network wan --release` also ran the calibrated netem
case. Only the plain namespace exercises the managed frame history.
The [three reopen cases](../../tests/contracts/libtorrent_peer/wan/managed.rs)
preceded the [seven completed reconnections](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs)
in the single-threaded test listing. The seek with a request in flight recorded
49 frames, 11 cancels and 7 replacements on arm64, and 35, 9 and 1 on x64.
Each remaining trace on both systems had 24 frames without a repeated request.
No frame named the verified prefix. Every replacement followed a cancellation
of that block. All twelve remaining blocks were delivered in every trace.

SHA-256 of plain.json on arm64 and x64, respectively:

- `842e6cffc18f2e722d39df3e29d6a7a956956c3dda217c6ff81342522ae4626c`
- `cdd65874e4d5b058b982f6d70b685bb8b48d13a5cc5c639f89e0fd4dd5b04984`
