# Upload a verified prefix during a managed download

Local checks on 2026-12-31 for [the managed policy](../decisions/managed-uploads.md).
The first probes started from 64e1344e. Implementation and regression tests at cf755901.
No public swarm, key service, private site, power interruption or mobile hardware.

## Before the fixes

- The [paused profile cut](../../tests/faults/profile/sharing.rs) could not
  select a goal at addition or edit it without a writer. Replaying an edit
  after a lost submission gave InvalidPlan. The upgrade accepted a collision
  with the new guard. After pruning, replacing a deleted stop command with a
  resume operation survived opening. An independent host's later policy
  appeared on creation at the same control version.
- [An offline download](../../crates/ito-profile/src/session/network/tests/start/uploads.rs)
  recorded an enabled grant on serial 2. A policy-only edit of a full writer
  advanced to execution generation 2. A late scan could retry a damaged task.
  A completed independent writer could still display Active after a new
  network version.
- [At a 1 to 1 threshold](../../tests/contracts/selection/checkpoint/sharing/goals.rs),
  five bytes in each direction met the goal. With 20 received, both a lost
  disable reply followed by a reopen and an ordinary periodic seal returned
  Active instead of Stopped. Check both original and later revisions.
- An open seal from a missing writer gave exact totals. Treating every open
  seal as a gap then hid the live ratio of 16,384 to 65,536 between a seal
  and the next live report. The actual registration distinguishes the two.
- The isolated receiver treated a repeated UNCHOKE as a second grant.
  The pinned library sends it at handshake and can repeat it in
  `peer_connection::incoming_interested`. Both connections delivered
  the exact prefix bitfield, two UNCHOKEs and one reply. Require one
  request and validate the response type, coordinates and content.

## Checks on the way to cf755901

- macOS arm64 debug. 19 SQLite checks covering upgrades, rollback,
  kills on either side of acceptance, repeated request and different
  authority, damaged links, counter changes and retirement. 22 selection
  contracts, including [failed stop commits](../../tests/contracts/selection/checkpoint/sharing/goals/proof.rs).
  Roll back authorization, events and counters together. After pruning
  reject removal, a different valid condition and substituted coordinates.
  Check the original request and receipt again after reopening.
- 60 managed session, parking, admission and control checks. Real
  download writer, fixture routes. Exercise an unchanged grant, a
  changed policy before and after local closure, a late old grant,
  completion of another selection, active holds and shutdown.
- [Policy round trips](../../crates/ito-ports/tests/sharing.rs) use all
  15 non-empty sets of four conditions with both operators, three
  phases and values through the full unsigned range. Unsupported phases
  fail before managed admission.
- Isolated Linux arm64 Btrfs debug. [Managed peer](../../tests/contracts/libtorrent_peer/wan/managed/upload.rs)
  verified the first 65,536 bytes offline after a clean shutdown. One
  request received a verified 16 KiB block and lost its socket at the
  byte goal. Reconfirm network on a fresh open, require a BEP 6 rejection
  for that same unchoked request. A different goal let the task resume
  uploading. Release the rest of the download only after observing Active.
  Confirm completion, read back all bytes and check the source sent only
  the missing suffix. No bytes from local verification added to the meter.

## Release checks at cf755901

- Isolated Linux arm64 Btrfs, Rust 1.99.1 and Python 3.11.16.
  `./tools/check.sh network wan --unshaped --release` passed 26 of
  26 with the managed upload marker. All ten reopen and reconnect traces
  covered 12 distinct missing pieces each, no repeated verified prefix.
  Four cancels on the third reopen, no replacement requests. No other
  cancels or autonomous retries. The upload phase timing in this suite
  belongs to an independent host.
- macOS arm64, one thread with no other builds. 15 managed checks,
  the paused [process cut](../../tests/faults/profile/sharing.rs) and
  five stop contracts passed. All 16 subscriptions delivered 65 rows
  and released the snapshot credits. Projection 120 bytes, status 224,
  TaskView 600. By arithmetic the four shared credits hold 6,990 rows.
  A maximum changed vector takes 652,800 bytes. Separate scratch for
  the bounded page and replay fits the same 1 MiB per stream.
- These are short correctness and layout checks. No sustained rates,
  RSS, loaded-seed rotation, B05 or physical-device results.

## Retained history review

At b18de678, changing the middle policy edit to desired=paused
survived opening and also appeared on a live scan. A digest alone
still allowed changing the kind to pause and clearing that digest.
The [ten cases](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/add/sharing/event.rs)
include a pruned predecessor, changed selection and changed completion.
Even after temporarily removing and restoring the relevant trigger,
opening and delivery must both refuse a changed record.

The catalog check also caught a repeated `advance_retention` in v17.
Keep 043 intact. Name all six replacement triggers distinctly in 048.
At dd934fa9 on macOS arm64, 43 SQLite tests passed including collision
rollback on either event rebuild, the earlier completion constraints,
receipt cross-checks, watch replay, forced exits and all ten cases.
