# Managed profile follow-up checks

2026-12-27, macOS arm64. Changes after `950a875` through `2ef2513`. For the
earlier host, platform and network results see [capabilities](capabilities.md#managed-profile).

## Retirement and exit evidence

- T11. [A real pending piece](../../tests/contracts/libtorrent/checkpoint/compatibility.rs)
  was waiting for verification at index zero. Direct managed shutdown refused the scan.
  Single-writer retirement closed the handles and advanced the revision once, retaining
  the claim and requiring a full recheck. No partial scan became a checkpoint.
- [A missing byte](../../tests/faults/profile/legacy/recheck.rs) held a supplied torrent
  in `MetainfoUnconfirmed`. Two closes succeeded in the same process. The old execution
  had a retirement, no checkpoint and one remaining claim. After repairing the file,
  the new picker verified the byte, playback returned it and removal released the claim.
  [The killed legacy writer](../../tests/faults/profile/legacy.rs) also reopened and retired
  with the same unconfirmed choice. [Startup close](../../tests/faults/profile/legacy/close.rs)
  exercised a ninth unanswered create, verified exits and refusal without proof.
- In an isolated macOS copy with process proof disabled, an immediate close at a confirmed
  one-byte recheck failed before the fix. After the change in `25d6c6f`, 40 observed scans
  closed cleanly without a seal. Reopen verified the byte and removal released the claim.
  This timing probe does not establish results on Windows, Intel Mac or x86-64 Linux.
- [Injected creation-time results](../../adapters/ito-sqlite/src/process_lock/file/tests.rs)
  distinguished unsupported metadata from permission failure. The former cleared old
  coverage and kept the descriptor locked. Replacing the named file failed verification.

## Restore, capacity and playback

- T07. [Restore fixtures](../../adapters/ito-sqlite/src/open/tests/restore/displaced.rs)
  covered damage, a newer schema, a foreign owner, an invalid backup, linked journals
  and interruption. [A killed writer](../../adapters/ito-sqlite/src/open/tests/interruption.rs)
  left the original main file, WAL and shared memory intact under the displaced name.
  [Profile restore](../../tests/contracts/libtorrent/profile/restore.rs) also reopened a
  backup over damage. The [catalog](../../adapters/ito-sqlite/src/open/tests/catalog.rs)
  checked trigger declarations across scripts of each version.
- T10. [Eight paused incomplete tasks](../../crates/ito-profile/src/coordinator/tests.rs)
  admitted a ninth. The parked task kept its files and version, then resumed with a
  new execution, a full check and a usable reader. This does not evict eight running
  incomplete writers that have no peers.
- [Transient reads](../../crates/ito-profile/src/reading/tests.rs) retried on the same
  session. [Admission and close](../../crates/ito-profile/src/coordinator/slots/tests/reading.rs)
  isolated busy and stale reads and rejected unproven exits and terminal failures.
- T09. [Worker return values](../../crates/ito-profile/src/playback/tests/exit.rs)
  were injected after releasing a real reader. Ordinary errors allowed reopening,
  removal or shutdown. Panic and corruption during drain prevented certification.
  [Pausing](../../tests/contracts/libtorrent/profile/reader.rs) invalidated the reader
  while leaving the same client able to resume.
- [A controlled resolver failure](../../tests/contracts/libtorrent/profile/keys.rs)
  reported a retry. [Worker results](../../crates/ito-profile/src/announce/status/tests.rs)
  and [route changes](../../crates/ito-profile/src/session/network/tests.rs) covered
  key priority, deferral, cancellation and a late reply for an older route.

## Builds and scope

- macOS arm64 release at `2ef2513` passed `./tools/check.sh native --release` with
  18 bridge tests, 39 profile unit tests, 141 managed and 36 peer cases, plus the
  offline example. The Windows MSVC SQLite Rust targets passed cross-target Clippy
  with the bundled C build skipped. No Windows link or execution was tested.
- Linux arm64 at `2ef2513` passed `./tools/check.sh network wan --unshaped` with
  24 of 24 cases verified, including [managed sessions](../../tests/contracts/libtorrent_peer/wan/managed.rs)
  and [announcement cancellation](../../tests/contracts/libtorrent_peer/wan/managed/tracker.rs).
  This used Btrfs, a private container with only loopback and an unprivileged test user.
  This run did not use traffic shaping, a public endpoint or a sanitizer.
- Across both ordinary workspaces, `./tools/check.sh` passed 1,291 Rust tests.
  A Windows-only Python check was skipped on macOS. Native debug at `56aff48`
  repeated the release counts after adding explicit cleanup for unused test locks.
- At `90c2d44` the crash fixtures also [probe the test volume](../../tests/src/crash.rs)
  independently of the lock record. All six process-lock contracts and nine affected
  native lifecycle and crash cases passed again. Both contract configurations passed Clippy.
