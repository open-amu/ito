# Playback after writer retirement

ef0c4397 on macOS arm64, 2026-12-30 UTC, Rust 1.99.1 and uv Python 3.11. Local disposable profiles.
[Rule](../rules/behaviour.md#playback) and [source choice](../decisions/no-direct-reads.md).

## Managed profile

The [eight-download control](../../crates/ito-profile/src/playback/tests/completion/direct.rs)
on dc63665f ended in Busy. All eight pickers had an incomplete selection. A paused completion
gave StalePlan. In the new run, three separate 33-byte reads across the completed file
matched every byte. All eight original execution numbers and driver identities survived.
The paused case read offline both before and after profile reopen. A completed live writer
also yielded to a ninth task without replacing the host reader.

## Release counts

Use the [direct worker probe](../../crates/ito-profile/src/playback/tests/completion/direct/limits.rs)
and the [full-window probe](../../tests/contracts/libtorrent/playback/direct/audits.rs) separately.
These are assertions on the scheduler ledger and physical calls. They do not estimate resident
memory or latency. Native release, one test thread, same host and local storage, no transfers.

Three release cases at ef0c4397, with no other local checks running. Run the
`ito-profile` native library tests matching `eight_incomplete_downloads` and
`direct_workers_are_bounded` in sequence. Then the native `libtorrent` contract
matching `a_full_window_audits_the_group`. All three passed. Including one earlier
preflight on the preceding integration base, both rounds stayed within the 32 MiB
logical payload budget together. Each submitted ten 16 KiB files, 8 MiB and another
255 bytes including preparation. Database and build writes are separate.

- Each retained group used 16,674 bytes of the delivery allowance. One 16 KiB piece,
  162 metainfo bytes and one 128-byte layout slot. Eight held 133,392 bytes. An
  additional reader on the same task and refusal of a ninth task left that unchanged.
  Idle expiry reduced the charge to 116,718 bytes. Replacement returned to 133,392.
  Shutdown left zero delivery bytes and an empty worker registry.
- With 256 nonempty selected files, an 8 MiB window read and verified 512 consecutive
  16 KiB pieces. Two whole-group audits, one on entry and one before delivery. Neither
  opening nor closing is included. The counter wraps the real file adapter. These
  audits are additional to path and length checks on each physical slice. All bytes
  matched, the snapshot and durable totals were unchanged and scheduler usage returned
  to zero. No estimate of Windows wall time from these counts.

## Correctness and failure boundaries

- [Proofs](../../tests/contracts/libtorrent/sources/verification.rs) rejected an altered
  outer layer under a valid content identity and each independently bad hybrid digest.
  The [native piece cases](../../native/ito-lt-sys/tests/piece.rs) include all 256 leaves of
  a 4 MiB piece and the last altered byte.
- [Direct repair](../../tests/contracts/libtorrent/playback/direct.rs) covered v1 with a
  selected neighbour and with an unselected sparse boundary, pure v2 and hybrid layers.
  Damage outside the requested slice blocked the entire window. One withdrawal, one event.
  A fresh native writer rechecked both pieces after SQLite reopen. Supplying only the
  damaged piece restored the complete verified file. Offline fixture submissions.
- The [exact limit](../../tests/contracts/libtorrent/playback/direct/budget.rs) reached
  64 MiB including the proof and cache. A further byte failed. Cancelling a window made
  room for another task. The detached reply retained its charge through close and returned
  it on refused delivery.
- [File movement](../../tests/contracts/libtorrent/playback/direct/custody.rs) before
  a second loan originally returned the first verified byte. The repeated poll now refuses
  and releases the group without retracting completion. Root displacement and member
  displacement are different failures. Both leave the player's destination untouched.
- [Worker handoff](../../crates/ito-profile/src/playback/tests/waiting.rs) includes
  queued and in-flight opens. [Late copies](../../crates/ito-profile/src/playback/tests/completion/expiry.rs)
  cover expiry and shutdown. The release of one reader cannot close another's physical pin.
- [Forced exit](../../tests/faults/profile/steps/direct.rs) before delivery and after
  withdrawal, [upgrade interruption](../../adapters/ito-sqlite/src/open/tests/interruption/v16.rs)
  and [lost commit results](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/direct/commit_result.rs)
  preserve the last committed decision. Pruning cannot restore the old completion.
- [Alternating two files](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/direct/spans.rs)
  read the immutable layout twice in eight decisions after previously reading it eight times.
  Removing a different selected claim or changing authority still denied access.

## Windows link ownership

At 6bba9c76 the Windows release link audit failed on the old object owner after splitting
the session-free bridge. [The portable checks](../../tools/native/test_linkage.py) reproduced
two incorrect owners and acceptance of a missing verifier. They now check all 53 declared
entries against their defining objects and reject substitution of the former API object.
Only the managed contract requires the verifier. Other programs may omit unused code.

## Recovery fixture

In the Linux core run on 6bba9c76, an immediate lifetime lock probe after descriptor
loss got WouldBlock. On macOS arm64 at 874f55ba a controlled duplicate reproduced that
result. A concurrent fork can hold the same open file description until exec. The CI
run did not identify a specific child. The [probe](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/coverage.rs)
now owns its process on Unix. It requires contention with the duplicate, immediate
success after last close, then Busy for the still-live PID and unchanged record bytes.
All 21 file lock tests passed. No change to lock release, waits or recovery.

No cold-cache, power loss, removable volume, physical Windows host or public-swarm claim.
