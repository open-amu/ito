# Playback cancellations and duplicate downloads

2026-12-30 UTC, macOS 27.3.1 arm64, Apple M5 Pro, 24 GiB, internal APFS on AC.
The [contract](#one-read-can-exceed-64-frames) exercises Ito. The [measurement](#three-supplier-diagnostic)
isolates the cost of two read patterns in the pinned libtorrent 2.0.16 picker.

## One read can exceed 64 frames

At `f954f556`, run the [controlled peer](../../tests/contracts/libtorrent_peer/resume/controlled.rs)
with `cargo test --manifest-path tests/Cargo.toml --offline --locked --target aarch64-apple-darwin --no-default-features --features native --test libtorrent_peer resume::`.
A single plain TCP metadata peer offered the [WAN file](../../tests/contracts/libtorrent_peer/resume/layout.rs).
Four 16 KiB prefix pieces were verified before a single seek covering the whole file.

For each missing piece the test queued up to four requests, submitted the real deadline,
and waited for a cancel for every other outstanding block. It then sent **every** queued
copy of just the wanted piece and waited for possession before submitting the next deadline.
Only that piece could be time-critical. Its completion emptied the set. The next
insert scheduled another pass through ordinary requests. Successive deadlines
cancelled three other blocks nine times, then two, one and zero. The picker could choose
the order of requests within each group.

The peer received 42 requests and 30 cancels. These alone exceed 64. All 42 replies
arrived (688,128 bytes beyond the prefix). Playback verified the file. Replaying the incoming
order with the [immediate WAN reply policy](../../tests/contracts/libtorrent_peer/wan/peer/wire.rs)
tripped `self.0.len() <= 4 * COUNT` at event 65 before the fix. The full exchange had 114
events. Delaying the replies forces the scheduling opportunity. The failed CI job 162968341828
retained no trace, so its exact sequence remains unknown.

The [bound](../../tests/contracts/libtorrent_peer/resume.rs) applies to this one-block-per-piece
fixture and a single non-FAST peer. In [DuringRequest](../../tests/contracts/libtorrent_peer/wan/managed.rs)
one timed-out seek with a live connection can precede the whole-file read. The earlier timeout
has no connection. Allow all M = 16 − 4 = 12 remaining blocks for that extra pass.
The [single reader](../../crates/ito-runtime/src/playback/demand.rs) requests each missing piece
once in the successful whole read. Eight limits concurrent slots. Each later empty-to-nonempty
transition requires at least one more completion. Conservatively allow a deferred pass to
cancel every remaining block, including a possible trailing cancel without a replacement.

- At most 12 + (12 + 11 + … + 1) = 90 cancels, with at most 13 on any block.
- Each cancel adds at most one replacement request and one reply. The limit is
  2 × 12 + 3 × 90 = **294 frames**. Tests accept the boundary and reject frame 295.
- Prefix exclusion, per-block ordering, final coverage, byte totals and zero repeats
  [without playback](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs) still apply.

## Three-supplier diagnostic

Commit `49f06683`, `./tools/check.sh network playback --cancels`, optimized static build.
Three independent loopback seeds, encrypted TCP with FAST replies, 4 MiB/s upload cap
each, receiver capped at 16 MiB/s. Each [relay](../../bench/network/playback/cancels.py)
delays each direction by at least 10 ms after arrival. No injected loss or cache purge.
Every trial starts a fresh 64 MiB v1 file, three connected seeds and an empty receiver.
The timer runs from opening the payload gate to the torrent completion alert. It includes
startup rate limiting. Late messages and playback must drain before accepting a sample.

- **D** downloads without playback.
- **S** reads and rehashes one piece at a time, issuing at most one deadline.
- **W** models successive aligned 8 MiB reads. Within each window the [probe](../../native/ito-lt-sys/probe/playback/cancels/sequential.hpp)
  fills up to eight slots and refills on verified replies in any order. At 256 KiB, 1 MiB and
  4 MiB that means 32, 8 and 2 pieces per window, at most 8, 8 and 2 concurrent slots.
  Held pieces occupy slots but get no deadline. Missing pieces share a 20 s window
  deadline, including refills. Both playback arms restore priority on possession and verify each explicit read alert.

The players read as quickly as possible. There is no media clock, seeking, host scheduling,
SQLite, managed disk or full Ito latency measurement here. Read waits include rehashing.
Per size, four groups in order D S W, W S D, D W S, S W D. Both comparisons use the same
download in each group. The predeclared flags were median added discarded bytes above
5% of useful bytes, or all four paired download times above 1.10× control. Ranges are
observed extrema. Four pairs cannot establish a 95% interval or a baseline verdict.

[Request and arrival histories](../../native/ito-lt-sys/probe/playback/cancels/requests.hpp)
independently track 4,096 distinct 16 KiB blocks across all peers. Repeated request bytes
equal FAST rejects × 16 KiB plus actual duplicate payload. Duplicate bytes must also equal
received payload minus 64 MiB, the redundant byte counter and the sum of all waste reasons.
Only `ses.waste_piece_cancelled` is explicitly attributed to cancellation. The probe checks
all three sender totals against their individual receiver counts and verifies the final digest.

## Duplicate payload by read pattern

**Single pieces overstated the median extra traffic for 256 KiB and 1 MiB.** With 4 MiB
pieces the two-slot window received more duplicates in each group. Only S at 256 KiB
and 1 MiB crossed the median traffic threshold.

Medians of paired differences (MiB and % of 64 MiB) and time ratios, with observed ranges.

| Piece | Read | Added MiB [range] | Added / useful | Time / D [range] |
|---|---|---|---|---|
| 256 KiB | S | 6.05 [5.12–7.67] | 9.46% | 1.087 [1.027–1.118] |
| 1 MiB | S | 6.41 [4.48–7.61] | 10.02% | 1.129 [1.104–1.164] |
| 4 MiB | S | 1.72 [0.08–3.02] | 2.69% | 1.109 [1.012–1.239] |
| 256 KiB | W | 1.71 [0.50–2.30] | 2.67% | 1.021 [1.001–1.157] |
| 1 MiB | W | 1.27 [1.05–3.89] | 1.98% | 1.068 [1.002–1.197] |
| 4 MiB | W | 2.50 [0.39–3.42] | 3.91% | 1.109 [1.001–1.165] |

W stayed below 5% at the median. Individual W trials at 1 and 4 MiB exceeded 5%.

**The time ratios cannot establish a slowdown**, even for S at 1 MiB, where all four exceeded 1.10×.
The seeds receive upload quota every 500 ms (`session_impl::on_tick`, default `tick_interval`).
This cycle affects both completion times and read waits. Of 36 transfers, 21 finished within
60 ms of a half-second mark. One tick is about 8% of a 6 s download, close to the 10% threshold.
The receiver counts duplicate bytes directly, independently of the timing measurements.

### Wire counts

Each column is a separate median of four trials. Deadlines count missing admissions.
The observed peaks of pending missing slots were 0 for D, 1 for S and 8, 8, 2 for W.
Those are observer counts. The picker can finish pieces between observations.

| Piece | Arm | Deadlines | Requests | Cancels | Rejects | Repeat requests MiB | Duplicate MiB | Cancelled waste MiB |
|---|---|---|---|---|---|---|---|---|
| 256 KiB | D | 0 | 4126 | 0 | 0 | 0.47 | 0.469 | 0.000 |
| 1 MiB | D | 0 | 4118 | 0 | 0 | 0.34 | 0.344 | 0.000 |
| 4 MiB | D | 0 | 4121.5 | 0 | 0 | 0.40 | 0.398 | 0.000 |
| 256 KiB | S | 20 | 14823.5 | 12643 | 10337.5 | 167.62 | 6.695 | 2.000 |
| 1 MiB | S | 11.5 | 11928.5 | 8898 | 7469 | 122.38 | 6.633 | 1.727 |
| 4 MiB | S | 5.5 | 7401 | 3878 | 3191.5 | 51.64 | 2.117 | 0.266 |
| 256 KiB | W | 41 | 5024 | 1025.5 | 808 | 14.50 | 1.875 | 0.383 |
| 1 MiB | W | 24.5 | 7261 | 3326.5 | 2988 | 49.45 | 1.531 | 0.719 |
| 4 MiB | W | 6 | 5993 | 2072 | 1696.5 | 29.64 | 2.898 | 0.328 |

Across all sizes, libtorrent attributed 1,103 of 3,957 duplicate S blocks and 413 of
1,790 duplicate W blocks to cancellation. It tagged 2,568 and 1,190 respectively as
unknown. No bytes were attributed to timeouts or closing. Even D had late and end-game
traffic. The excess over D estimates the effect of changing the workload. The counters
do not explain every duplicate's cause.

### Transfer and read costs

Nearest-rank p50 / p95 for completion (four trials) and read waits pooled by arm and
size (1,024, 256, 64 single reads or 32 windows). Goodput and CPU are medians. CPU seconds
per useful GiB include both children and the relay, from seed setup through teardown.
Every trial wrote 128 MiB of logical payload including setup. The matrix took 351.87 s
across trials and wrote 4,608 MiB. One additional 256 KiB window preflight brings the
total to 4,736 MiB of the 6 GiB budget. Physical disk traffic was not measured.

| Piece | Arm | Completion s | MiB/s | CPU s/GiB | Wait per read ms |
|---|---|---|---|---|---|
| 256 KiB | D | 6.44 / 6.52 | 9.88 | 19.50 | — |
| 256 KiB | S | 6.73 / 7.09 | 9.34 | 25.60 | 0.24 / 71.79 |
| 256 KiB | W | 6.53 / 6.96 | 9.68 | 27.59 | 6.35 / 5019.62 |
| 1 MiB | D | 6.02 / 6.09 | 10.63 | 19.48 | — |
| 1 MiB | S | 6.64 / 7.02 | 9.38 | 24.62 | 0.82 / 570.24 |
| 1 MiB | W | 6.41 / 7.09 | 9.90 | 26.77 | 509.51 / 1987.13 |
| 4 MiB | D | 6.03 / 6.43 | 10.55 | 20.37 | — |
| 4 MiB | S | 6.52 / 7.46 | 9.52 | 24.31 | 3.38 / 1984.93 |
| 4 MiB | W | 6.52 / 7.02 | 9.53 | 25.68 | 7.33 / 3512.56 |

S and W wait for different byte counts. At 256 KiB the median first read took 440 ms for S
and 5,019 ms for W (3.52–5.51 s). A single 4 MiB piece took 1.98–3.94 s on the first read.

The SHA-256 of the 36 JSON lines in execution order, including LF and excluding build output, is
`807d3577d11031ac165e12f14ec2061bb7f1350ff0824575fe60764e3894217f`.
