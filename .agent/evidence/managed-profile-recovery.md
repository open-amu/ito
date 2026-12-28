# Managed recovery, concurrent playback and private trackers

2026-12-27. Baseline `71b86ec`, production code through `1c5dca0`. See also the
[earlier managed profile runs](managed-profile.md).

## Recovery on macOS arm64

- T05, T11. [Deleting or moving a running task directory](../../tests/contracts/libtorrent/profile/deletion/folder.rs)
  previously stalled removal for 20 seconds. Closing also failed. With `971e0d5` and
  `dabcee9`, removal and close followed by reopen and removal both succeeded.
  [Late loss](../../tests/contracts/libtorrent/checkpoint/shutdown/deletion.rs)
  exercised closure before selection and after capture. [Discovery](../../tests/contracts/libtorrent_peer/discovery.rs)
  covered a silent peer before metadata. [File checks](../../tests/contracts/files/folder.rs)
  kept a replacement, alias or missing lease from certifying the loss.
- In an isolated debug copy of `dabcee9` only the process-lock support predicate was
  changed to false. All 52 selected native contracts, 29 profile tests and two discovery
  cases passed with one test thread. This exercises the refusal of independent exit proof
  on macOS. It does not establish other platforms' file or lock semantics.
- T10. [Eight refused choices](../../tests/contracts/libtorrent/profile/capacity.rs) initially
  kept the ninth task at Capacity. At `32393ad` one writer yielded. Nine claims survived
  until the ninth task was removed. Reselecting the parked task produced a checkpoint.
- T09. [Choosing the two surviving files](../../tests/contracts/libtorrent/profile/survivors.rs)
  changed from Incomplete to WantedOnly without a second reopen at `a686108`.
  [A changed restart selection](../../tests/contracts/selection/checkpoint/restart.rs)
  required a hash outside the prior bitmap before its first seal.
- T07. [Displaced databases](../../adapters/ito-sqlite/src/open/tests/restore/displaced/damage.rs)
  at `efd5f28` covered damage to bytes 68–71 and 40–99. A matching profile restored.
  A foreign profile was refused under both cuts.
- T01, T11. At `4d54715`, [three paused choices](../../crates/ito-profile/src/coordinator/tests/reselection.rs)
  retained all receipts and sealed only version three. [Forced exit](../../tests/faults/profile/owner.rs)
  covered a second explicit change and two subsequent opens. [History validation](../../tests/contracts/files/preselection/replacement.rs)
  rejected a fabricated outcome and incorrect ordering.

## Linux arm64 resumption

The torrent held four pieces and needed twelve more. Each piece was one 16 KiB block.
An isolated replay at `8d81d2f` used the original immediate whole-file read and byte
assertion. Only the seed fixture changed. It buffered frame kinds and indexes in a
fixed array and printed them after the connection ended. The first two runs sent
twelve blocks each. Run three reproduced **212,992 bytes instead of 196,608**.

The seed served pieces 4 through 15, then received seven cancellations. Only piece 13
was requested and served again. Both requests for that index started at offset zero
and covered 16,384 bytes. No verified prefix piece was requested.

The autonomous control at `1f6aaa4` excluded concurrent playback. At `71b86ec` a
[synchronized seed](../../tests/contracts/libtorrent_peer/wan/peer/wire.rs) held
the first ordinary reply while a reader sought a different missing piece.

| Baseline run | Requested | Sent | Cancelled | Repeated sends |
|---|---:|---:|---:|---:|
| 1 | 16 | 16 | 9 | 4 |
| 2 | 15 | 15 | 10 | 3 |
| 3 | 20 | 20 | 11 | 8 |

All three runs requested only pieces 4 through 15. In the first, the seed received a
request for piece 14, sent the block, received a cancellation and then served it again.
In libtorrent 2.0.16, the first deadline on a missing piece posts
`torrent::cancel_non_critical`. Forced `peer_connection::cancel_request` returns
outstanding blocks to the picker even if a reply is already in flight.

At `140640e` [picker priorities](../../native/ito-lt-sys/cpp/torrent/read_deadlines.hpp)
replaced time-critical deadlines. The [native contract](../../native/ito-lt-sys/tests/native/torrent/playback.hpp)
checks ordering, cancellation and ordinary priority. The [managed test](../../tests/contracts/libtorrent_peer/wan/managed.rs)
covers autonomous resumption, immediate playback and the synchronized seek. Ten consecutive
runs with the final production logic passed all three paths. The seed sent exactly 196,608
bytes after reopen each time. The synchronized path verified one request and one send
per missing piece with zero cancellations. This makes no claim about lossy links,
multi-peer endgames or B04 latency.

## Private HTTPS handoff

- The baseline accepted both a nested second announcement and a second site while the
  first was healthy. At `2263c5c`, [both refusals](../../tests/contracts/selection/discovery/private.rs)
  preserved the first site. [A real HTTPS pair](../../tests/contracts/libtorrent_peer/wan/tls/switch.rs)
  verified a live handshake, one lookup while healthy, a 503 on update, the closed peer
  socket and a fenced action. Only a newer sequence reached the second site.
- The [managed entry](../../tests/contracts/libtorrent_peer/wan/managed/private.rs) initially
  stalled before any lookup. Enabling platform trust at `2cb5b5e` allowed 503 failover.
  Redirect, oversized response and filtered endpoint still stalled. At `1c5dca0`
  [two separate origins](../../tools/native/wan_tls.py) verified the credentials and event
  for each request. All four cases delivered the verified file through the second site.
  The filtered first endpoint needed no lookup. No redirect was followed.

## Verification scope

- On Linux arm64, `./tools/check.sh network wan --unshaped` at `1c5dca0` passed
  24 listed cases and all 12 TLS scenarios. The runner used isolated loopback,
  an unprivileged account and Btrfs. The native peer target passed Clippy.
  No public contact or traffic shaping was involved.
- On the same Linux revision, `./tools/check.sh native --sanitizer address` passed
  18 bridge cases, 88 driver and 45 profile unit tests, 160 libtorrent and 63 peer
  cases and the offline example without an address or leak report. The isolated WAN
  cases require the separate plain run above.
- On macOS arm64, `./tools/check.sh native` and `./tools/check.sh native --release`
  each passed 18 bridge cases, 45 profile unit tests, 161 libtorrent contracts,
  37 peer cases and the offline example. Only the Linux run exercised the isolated
  network scenarios.
- The MSVC x86-64 target passed Clippy for the domain, ports, engine, runtime,
  file adapter and SQLite adapter. The SQLite C build was omitted. No Windows
  runtime, Intel Mac or x86-64 Linux run is implied.
- The macOS workspace run of `./tools/check.sh` passed 1,330 Rust tests across the two
  workspaces, with zero ignored. One Windows-only Python case was skipped. Ten serial
  repetitions of the four directory-loss cases, capacity, survivors and paused reselection
  passed all 70 checks in the debug binaries.
