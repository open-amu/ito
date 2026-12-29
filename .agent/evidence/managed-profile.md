# Managed profile follow-up checks

2026-12-27, macOS arm64. Changes after `950a875` through `2ef2513`. For the
earlier host, platform and network results see [capabilities](capabilities.md#managed-profile).
Later [recovery, concurrent playback and private tracker checks](managed-profile-recovery.md)
cover directory loss, repeated selection, transport handoff and the extra Linux block.

See [task status](managed-profile-status.md) for sealed selection progress, admission, damaged
pieces, live subscriptions and the new idle diagnostics.

## Public downloads before stored progress

On 2026-12-29 a macOS arm64 release host at `d3a865a2` used the public profile API
with a 730 MiB Kali netinst image. The final SHA-256 matched after a full download,
a process kill followed by restart, and repair of 16 KiB overwritten after completion.
Pausing, switching networks and temporarily moving the download directory each allowed
transfer to resume. Every explicit close returned `Clean`.

All six starts and both resumes briefly reported a network restriction. Pausing and
reopening a paused task lost the verified byte count. The [regressions](managed-profile-status.md#selection-progress-and-routing)
use controlled routes and checkpoints. The public run predates those fixes.
Concurrent downloads shared a connection. A second public tracker returned a single
address per request, so these observations establish no throughput bound.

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

## Second review

2026-12-27, macOS arm64, changes after `ca848c9` through `8d81d2f`.

- T11. [Five deletion scenarios](../../tests/contracts/libtorrent/profile/deletion.rs) removed
  the selected file after close or while the writer was live. A pre-send refusal reported
  `Files`. The old writer remained removable. A close without a seal preserved the claim
  and user intent. Reopening never recreated the missing file.
- [Native disk failures](../../tests/contracts/libtorrent/checkpoint/shutdown/deletion.rs)
  included a denied write before the first checkpoint. The same driver closed without
  certifying a sample. A motion refused before native dispatch gave no false acknowledgement.
  [A damaged base](../../tests/contracts/libtorrent/network/availability.rs) still surfaced
  the native fault and withdrew the route. The same deletion, shutdown, lifecycle and network
  availability cases passed 21/21 in a macOS copy with process exit proof disabled.
- T09. [After close](../../crates/ito-profile/src/coordinator/tests/reselection.rs) and
  [after yielding](../../crates/ito-profile/src/coordinator/tests.rs), a paused task accepted a
  new selection before dispatch. [Process termination](../../tests/faults/profile.rs) included
  a kill after replacement and two reopens. [Unsent selections](../../tests/contracts/selection/checkpoint/shutdown/retirement/unsent.rs)
  preserved the receipt and flushed only an installed picker. A held handle prevented handoff.
  [Released successors](../../tests/contracts/selection/checkpoint/shutdown/retirement/released.rs)
  reopened after rejected dispatch. A surplus historical file still failed validation.
- T07. [Restore over damage](../../adapters/ito-sqlite/src/open/tests/restore/displaced/damage.rs)
  covered the schema format, unknown WAL version, inconsistent epoch and confirmed exhaustion.
  Foreign databases stayed intact. An [interrupted archive](../../adapters/ito-sqlite/src/open/tests/interruption.rs)
  retained both main files and their journals. [Creation time injection](../../adapters/ito-sqlite/src/process_lock/file/tests.rs)
  excluded both zero and pre-epoch timestamps from proof.
- T10. [A held retirement](../../crates/ito-profile/src/coordinator/tests.rs) displaced just
  one session for one waiting task. An [aged heartbeat](../../crates/ito-profile/src/coordinator/slots/tests.rs)
  preserved the original completion. [Eight terminal negative scans](../../tests/faults/profile/legacy/recheck/capacity.rs)
  made room for further work while retaining their claims.
- [Announcement outcomes](../../crates/ito-profile/src/announce/status/tests.rs) separated
  source batches and slots through 1,800 deferred turns. [Peer delivery](../../crates/ito-runtime/src/network/discovery/offer/tests.rs)
  covered contention before and after the call, cancellation, a stale route and exhausted retries.

### Verification scope

- On macOS arm64, `./tools/check.sh native` and `./tools/check.sh native --release` each
  passed the offline example, 18 bridge cases, 44 profile unit tests, 151 libtorrent
  contracts and 36 peer contracts on the final code.
- The SQLite crate passed Rust Clippy for `x86_64-pc-windows-msvc` with the SQLite
  C build skipped. No Windows, Intel Mac or x86-64 Linux runtime was exercised.
  The zero-time and missing-time cases used injected metadata.
- Across both ordinary workspaces, `./tools/check.sh` passed 1,318 Rust tests.
  One Windows-only Python test was skipped. Both workspaces passed formatting and
  Clippy again after the final driver change.
- On Linux arm64, [managed reopen](../../tests/contracts/libtorrent_peer/wan/managed.rs)
  at `8d81d2f` once counted 212,992 bytes for a 196,608-byte remainder. This recurred in
  one of 20 direct runs. Ten instrumented runs missed the race. At `1f6aaa4` ten direct
  repetitions passed with playback delayed until completion. This measured autonomous
  resumption only. A [replay with frame capture](managed-profile-recovery.md#linux-arm64-resumption)
  at the original revision reproduced the exact excess and identified the repeated piece.
- `./tools/check.sh network wan --unshaped` verified 24/24 cases at `1f6aaa4`, including
  both managed contracts. The Linux native peer test target passed Clippy. An unprivileged
  runner used Btrfs and isolated loopback. No public network, shaping or sanitizer run.
