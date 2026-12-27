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

2026-12-27, macOS arm64 and Linux arm64 (Debian container, Btrfs), based on `7592c48`. The two
[managed process tests](../../tests/faults/managed/process_lock.rs) used local files and a
simulated backend holding real writer handles. A live thread blocked both open paths after
store close and guard abandonment. After SIGKILL a new owner settled a bound writer and an
unanswered create only with an unused successor and exclusive custody. Replacement,
deletion, truncation, an ordinary host, restore and local registration withheld coverage.
The [inherited descriptor](../../adapters/ito-sqlite/src/process_lock/file/tests.rs)
kept the lock after SIGKILL until the inheritor exited. The [shutdown tests](../../adapters/ito-sqlite/src/process_lock/tests.rs)
also required the final registration to return. No other target is enabled for this proof.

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
