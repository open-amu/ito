# Capability evidence

What has been shown to work, and under which conditions. State: 2026-12-25, up to commit
`39f23d7`. Scope: the standalone BitTorrent engine on macOS arm64, and an isolated Linux network
for everything that talks to other addresses.

"Covered" means that there is a positive case, a failure or refusal, and recovery after a killed
process, for the listed scenario. It is a list of scenarios, not a pass rate.

| Result | Items |
|---|---|
| Covered in the listed scenario | 76 |
| Shown at process level only: system key stores on macOS, on Linux and Windows, and on Android | 3 |
| Deliberately closed: bare magnets, forced encryption and anonymity on the public network, and WebSeed payload with automatic port mapping | 2 |
| Waiting for a real device: iOS data protection key store | 1 |
| Total | 82 |

## Limits of these results

- Public network access was verified in an isolated network with the same address registry, not on
  the open internet. It stays off by default.
- Recovery after host and writer died together in this table used a supervising parent
  process. See the separate [process lifetime lock](#process-lifetime-lock) checks below.
- Android and iOS results from emulators do not stand in for a device.
- HTTP downloads, the SDK, remote management and moving a task between machines do not exist.

## Where the tests are

| Area | Tests |
|---|---|
| Commands, receipts, grants, limits | `tests/contracts/`, `tests/faults/atomicity.rs`, `tests/faults/lost_reply.rs` |
| Lost writer reply, surviving writer, backup | [lost_writer.rs](../../tests/faults/lost_writer.rs) |
| Restart from a checkpoint, playback, uploads, shutdown | [checkpoint.rs](../../tests/faults/checkpoint.rs) |
| Host and writer died with an open question | [offline.rs](../../tests/faults/offline.rs) |
| Unanswered creates, including repeated losses and a restored backup | [offline/creation.rs](../../tests/faults/offline/creation.rs) |
| Migration and backup interrupted | [interruption.rs](../../adapters/ito-sqlite/src/open/tests/interruption.rs) |
| Trackers, DHT, PEX, listening, proxy, NAT-PMP | [libtorrent_peer/wan.rs](../../tests/contracts/libtorrent_peer/wan.rs), [wan.rs](../../tests/faults/wan.rs) |
| Sealed sources and key rotation | [keychain.rs](../../tests/faults/keychain.rs) |

Open platform work is listed in [platforms](platforms.md).

## Process lifetime lock

2026-12-30 UTC. [Enabled targets](engine-exit-proof.md) and [assumptions](../decisions/exit-needs-independent-proof.md).

- macOS arm64 at `868e85a8` passed six remounts on APFS and journaled HFS+. A living owner blocked
  both opens after losing its lock. An ordinary user retained proof across two opens with
  the old PID occupied by a process of another user in a simulated reuse.
- Linux arm64 at `9829d0dd` [recovered an unsealed task](linux-exit-proof.md) across Docker PID
  namespaces on Btrfs after SIGKILL. The live owner blocked both opens. A second open kept the claim.
- Linux x64 [CI at `ec210b00`](linux-exit-proof.md#linux-x64-ci) passed remounts and container recovery
  on XFS, ext4 and Btrfs. A hidden living writer on a changed disk and both snapshots received no proof.
- [Windows 11 x64](windows-exit-proof.md) on local NTFS passed live lock loss, VHDX reattachment and recovery before the first seal.

## Managed metainfo

2026-12-27, macOS arm64, working tree based on `c21dc69`. These checks are separate from the table above.

- The [same-layout successor](../../tests/contracts/libtorrent/checkpoint/compatibility.rs) received a new
  writer on the base commit after one piece hash changed. The new check refused the handoff.
- [Admission](../../tests/contracts/files/metainfo.rs) covered both hybrid hashes, maximum inputs and
  restoration. [Process death](../../tests/faults/managed/metainfo.rs) preserved live bytes and, after
  release, only the evidence for replay.
- [Upgrade from version 13](../../adapters/ito-sqlite/src/open/tests/upgrades/v13.rs) covered rollback and
  reopening. [Legacy recheck](../../tests/contracts/selection/checkpoint/metainfo.rs) covered a match
  outside the saved bitmap and a blocked writer when no selected piece matched.
- On Linux arm64, a Debian container with Btrfs ran the native AddressSanitizer check at
  `63cef76`. All 18 bridge, 118 managed and 60 peer cases passed. This excludes isolated WAN runs.

## Selection before dispatch

2026-12-27, macOS arm64, working tree based on `63cef76`. The base returned `Domain(NotReady)`.
The [queued choice](../../tests/contracts/files/preselection.rs) survived reopening, rejected changed
content and retained the original receipt after binding. [Killing the host](../../tests/faults/managed/metainfo.rs)
left the choice pending on two reopens. [Native readback](../../tests/contracts/libtorrent/checkpoint/running.rs)
confirmed the priorities before the first running checkpoint.

## Stored profile identity

2026-12-27, macOS arm64, working tree based on `3436505`. [Opening and restoring](../../adapters/ito-sqlite/src/open/tests/profile.rs)
covered missing data, the wrong profile and repeated activation of one backup.
[Interruption](../../adapters/ito-sqlite/src/open/tests/interruption.rs) covered the displaced database.
[A killed host](../../tests/faults/restart/outcomes.rs) reused its unsent session and dispatched once.

## Writer retirement

On macOS arm64 the [runtime contracts](../../tests/contracts/selection/checkpoint/shutdown/retirement.rs)
covered close without a checkpoint, retry after a successful flush, stale identity and a lingering handle.
[Exit contracts](../../tests/contracts/selection/checkpoint/shutdown/retirement/exit.rs) exercised
an unconfirmed change and repeated lost creates. [The killed host](../../tests/faults/managed/process_lock/successor.rs)
needed a separate grant after retirement. These tests use real files and a controlled driver.

## Network budget shares

2026-12-27, macOS arm64, working tree based on `b65b8eb`. With SQLite and a controlled
driver, [four simultaneous grants](../../tests/contracts/network/budget.rs) exactly filled
the profile budget. A fifth consumed no send right. A [kill during activation](../../tests/faults/network/inspection.rs)
preserved the original share and required inspection. Restoring the backup reset the policy.
[The v13 upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/v13/network.rs) kept the
old grant and retried a failed migration with its backup intact.

## Scheduling

2026-12-27, macOS arm64, working tree based on `a0c06a6`. Over five seconds of controlled
monotonic time, [a continuously unfinished stop](../../tests/contracts/control/stopping.rs)
produced one send, ten inspections and twelve SQLite commits including the original grant.
[A blocked driver](../../tests/contracts/limits/instances/blocked.rs) held its original files
while a second session confirmed a pause, stopped and released its own files.

## Managed profile

2026-12-27, arm64. The [facade](../../crates/ito-profile/src/lib.rs) introduced in
`cdd4997` was checked at `13b191f` in debug and release on macOS. Both ran the
[offline example](../../crates/ito-profile/examples/managed_profile.rs), 18 bridge tests,
21 profile unit tests, 136 managed contracts and 36 peer cases. The isolated network
scenarios require their own runner. See [follow-up checks](managed-profile.md).

- T08. [Subscribers and readers](../../tests/contracts/libtorrent/profile/reader.rs)
  covered a commit after the snapshot, stream invalidation and two readers sharing
  one writer. [Restore](../../tests/contracts/libtorrent/profile/restore.rs) rejected
  old requests and authorizations. [Key and policy changes](../../tests/contracts/libtorrent/profile/keys.rs)
  preserved both intents while closing and reopening routes.
- T10. [Capacity](../../crates/ito-profile/src/coordinator/tests.rs) covered a ninth
  task, a retained reader, a blocked drain and independent progress. A
  [panicked worker](../../crates/ito-profile/src/coordinator/slots/tests.rs) kept its
  slot and remained visible after removal. See [controlled timing](#scheduling).
- T11. The [automatic host](../../tests/faults/profile.rs) had ten kill scenarios.
  A [manually stepped writer](../../tests/faults/profile/steps.rs) held six precise
  barriers before the next call, including after readback and before the first seal.
  Both checked the original receipt, intent, selection and claim on two reopens.
  [Closing during startup](../../tests/faults/profile/legacy/close.rs) settled nine
  inherited writers with valid proof and refused a missing proof.
- At `8290da3` macOS and Linux (Debian container, Btrfs) passed five process-lock
  unit tests and six [process contracts](../../tests/faults/managed/process_lock.rs).
  A [second kill](../../tests/faults/managed/process_lock/successor.rs) covered both
  unanswered and bound creates following a clean handoff. A pre-existing execution
  and a stopped writer with retained files [remained excluded](../../tests/faults/managed/process_lock/handoff.rs).
- [Resource and CPU measurements](host-cpu.md#managed-profile) use the diagnostics
  shipped in `109b716`. They do not establish B01 or qualify mobile devices.
- At `91edd75`, Linux arm64 on isolated loopback passed
  `./tools/check.sh network wan --unshaped`. [Managed transfers](../../tests/contracts/libtorrent_peer/wan/managed.rs)
  recorded no TCP opens or UDP sends before confirmation on either open. The second seed
  supplied only the missing bytes. Removal and close each started with four
  [simultaneous requests](../../tests/contracts/libtorrent_peer/wan/managed/tracker.rs)
  to silent trackers. Both finished within 15 seconds. No netem or public Internet.
- The same revision passed `./tools/check.sh native --sanitizer address` on Linux
  arm64 with 18 bridge cases, 21 profile tests, 135 managed and 62 peer cases
  plus the example, without a sanitizer report. Only the separate isolated run
  exercised WAN traffic. On macOS the ordinary workspace check passed 1,282
  Rust tests. One Windows-only Python test was skipped.
