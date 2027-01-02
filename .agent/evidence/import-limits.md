# Import boundaries and verified slices

The [comparison](../../tests/contracts/libtorrent/import_limits.rs) feeds identical bytes
to the pinned `torrent_info` parser under the maintainer's qBittorrent defaults and to
`Torrent::parse`. The probe checks the library result, including the two hash families,
piece length, piece count and file slots. It never starts a session. Every difference
must appear with its exact reason. [Selection](../../tests/contracts/libtorrent/import_limits/selection.rs)
is checked separately, including receipt replay and a shared edge.

## Before the changes

At `b9a692c1` all the following loaded upstream. Ito returned 38 invalid and 12 limit
errors. The byte limit masked some count failures. Compare each dimension again after
raising the byte limit.

| Cases | Difference |
|---|---|
| 19 widths | v1 at 1, 16,383, 16,385, 4,194,305 and 536,854,528 bytes. All formats at 8, 16, 32 and 128 MiB. v2 and hybrid at 256 MiB |
| 3 counts | 1,048,576, 1,048,577 and 2,097,152 hashes |
| 5 layouts | 8,193 and 100,000 payloads, 8,193 including padding, empty padding and a link |
| 5 envelope limits | 4 MiB plus one, 100 MiB, 3,000,000, 3,000,001 and 10,000,000 tokens |
| 9 interpretations | Unsorted keys, leading zero, duplicate key, inner tracker and tiers, private as 2, -1, string zero or integer 00 |
| 6 sources | 129 trackers, tiers or seeds, a 4,097-byte address, malformed list or tier |
| 3 combinations | Large private unsorted, large with many files, malformed tier with leading zero |

All 256 members worked, 257, 2,000 and 8,192 failed as `OutOfRange` after parsing.
Selecting the last of 8,192 read back one payload byte after 8,191 contiguous boundary bytes.
The first change removes the 19 width, three count, two byte and 3,000,000 token differences.
The second change at parent 9b3a875b started with 19 invalid and six limit errors.
It leaves only duplicate keys on the difference list. Two readers could select
different authority from the same bytes. Padding-only input parses but offers no
transfer. Links consume a hidden slot and create no filesystem entry. A private
flag other than canonical zero disables public discovery. Test extra encodings,
including leading zero string lengths and a 100 MiB input with a label. Retain
the original info even when adding an encoding hint would exceed the envelope.

On 2027-01-02 managed add, listing, creation counts and replay passed at
256, 257, 2,000, 8,192, 8,193 and 100,000. In a separate 8,192-slot selection
only the last byte is selected. Check that the first 8,191 bytes route to the
boundary file before the selected byte. A 2,000-member selection also changes
priority, reopens and removes. Eight 257-member tasks ran together under a soft
limit of 256 descriptors. The [rotation evidence](file-reopen.md) distinguishes
preparation, open handles, sync and recovery.

## Playing one episode

At 9b3a875b on 2027-01-01, [one of 24](../../crates/ito-profile/src/playback/tests/completion/episodes.rs)
plays during download and after pause. Initially the paused and shared-piece
cases returned StalePlan. The queued task still had a writer and restart waited
for the whole choice. The [handoff](../../crates/ito-profile/src/playback/tests/completion/episodes/handoff.rs)
now switches the same reader to a writer. The [restart barrier](../../crates/ito-profile/src/playback/tests/completion/episodes/restart.rs)
allows reading the verified episode while the rest awaits verification without
network activity. Check the complete [shared piece](../../crates/ito-profile/src/playback/tests/completion/episodes/boundary.rs)
and [changes of priority](../../crates/ito-profile/src/playback/tests/completion/episodes/switch.rs)
while retaining the remaining work.

## Linux arm64 release measurement

Run `./tools/check.sh network capacity --profile pieces` in the
[isolated network](../../docs/guides/performance-testing.md) using Python 3.11.
Linux arm64, Btrfs, optimized build, synthetic data only. One managed process per row.
The first read waits for the first 16 KiB on a cold picker, including piece availability
and verification. A media decoder is outside Ito. The [client](../../bench/network/capacity/profile/download/pieces.rs)
seeks twice. Only after the [second peer](../../bench/network/capacity/piece_peer.py)
receives the correct block is the second piece offered. Check the whole completed file,
close, reopen without the network, recheck and play across the seam. Check every output
byte against its original block number. After recheck, change byte zero and read from
byte one in the same block. Require untouched output, a piece-specific error and
withdrawn completion, then restore the fixture for independent verification. Warm
the proof before changing the large pieces. Peak RSS covers the client through exit.

| Format | Piece MiB | Peak KiB | First read ms | Reopen and check ms | Uploaded bytes |
|---|---:|---:|---:|---:|---:|
| v1 | 4 | 47816 | 117.9 | 143.1 | 16384 |
| v1 | 8 | 42220 | 102.4 | 155.8 | 16384 |
| v1 | 16 | 42476 | 103.0 | 173.5 | 16384 |
| v1 | 32 | 42496 | 180.1 | 205.0 | 16384 |
| v1 | 128 | 43052 | 459.5 | 446.2 | 16384 |
| v2 | 4 | 48496 | 78.9 | 132.8 | 16384 |
| v2 | 8 | 42392 | 102.7 | 130.1 | 16384 |
| v2 | 16 | 42648 | 103.5 | 144.8 | 16384 |
| v2 | 32 | 42356 | 129.8 | 154.1 | 16384 |
| v2 | 128 | 43032 | 284.8 | 217.1 | 16384 |
| hybrid | 4 | 48408 | 119.2 | 143.9 | 16384 |
| hybrid | 8 | 42384 | 104.6 | 154.7 | 16384 |
| hybrid | 16 | 42704 | 155.0 | 170.7 | 16384 |
| hybrid | 32 | 42724 | 204.9 | 222.3 | 16384 |
| hybrid | 128 | 43352 | 486.8 | 447.1 | 16384 |

With 128 MiB pieces a stream retains 256 KiB of authenticated digests per piece.
A private 4 MiB copy remains usable for small pieces. Direct, picker and upload
tests change a byte after verification and exercise partial-block requests, including
a changed byte just outside the requested interval. No result may escape.

These rows exercise a **completed file** on reopening. Replaying an incomplete
selection into a replacement picker still submits one entire piece at a time.
Libtorrent queues all of its writes on the network thread before any callback
can return a credit. A 32 MiB replay previously tried to hash beyond the written
bytes. Admission now covers up to 32,767 offline blocks. A full input and a full
set of queued copies may coexist. The measurements above do not bound that peak.
Peer writes still have 1,024 credits and a separate receive watermark.

## Common-size controls

The original 32 MiB trial at the same base alternated four runs per build.
The pre-change and candidate medians were 59.80 and 55.47 MiB/s for 1 MiB,
55.08 and 50.96 MiB/s for 4 MiB. The client samples completion every 100 ms
for runs lasting about 500–650 ms. The longer control also records the last
peer send independently from that poll.

Use `--profile pieces-control` with the same single-file v1 workload. A is
the saved optimized client from b9a692c1. B uses the new code. Only the
client binary varies. Each arm runs both widths at 128 MiB and 1 GiB.
Order ABBA BAAB, median MiB/s from first response to last send (peer)
or to verified completion (client). RSS is the maximum across the four
processes per cell. The tail is the time between the two clocks for
each run. Every output block must match the original block number.

### 128 MiB file

| Piece MiB | Client | Peer MiB/s | Client MiB/s | RSS KiB | Tail ms |
|---|---|---|---|---|---|
| 1 | b9a692c1 | 711.25 | 223.37 | 27052 | 450, 341, 447, 362 |
| 1 | candidate | 699.84 | 243.11 | 27152 | 345, 342, 311, 348 |
| 4 | b9a692c1 | 744.84 | 242.52 | 27100 | 463, 382, 340, 350 |
| 4 | candidate | 699.65 | 243.06 | 27152 | 346, 341, 344, 342 |

In a prior 128 MiB pass with the same product code, 4 MiB pieces gave
750.17 vs 751.11 MiB/s at last send and 223.15 vs 203.81 at completion.
In this pass the completion difference disappeared. The short completion
times cluster at 0.53 and 0.63 seconds. A single polling interval changes
the apparent rate substantially. Use the longer comparison for throughput.

### 1 GiB file

| Piece MiB | Client | Peer MiB/s | Client MiB/s | RSS KiB | Tail ms |
|---|---|---|---|---|---|
| 1 | b9a692c1 | 338.21 | 281.44 | 27100 | 611, 806, 610, 512 |
| 1 | candidate | 337.99 | 289.39 | 27152 | 604, 511, 507, 508 |
| 4 | b9a692c1 | 338.50 | 285.51 | 30348 | 610, 512, 612, 513 |
| 4 | candidate | 338.52 | 285.33 | 30220 | 709, 516, 513, 615 |

Peer medians differ by less than 0.1%. Verified medians changed by
+2.8% and −0.06%. No sustained slowdown is apparent. These loopback
runs measure neither a real Windows disk nor a phone.
