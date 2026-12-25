# Capability evidence

What has been shown to work, and under which conditions. State: 2026-12-25, up to commit
`ffec0d0`. Scope: the standalone BitTorrent engine on macOS arm64, and an isolated Linux network
for everything that talks to other addresses.

"Covered" means that there is a positive case, a failure or refusal, and recovery after a killed
process, for the listed scenario. It is a list of scenarios, not a pass rate.

| Result | Items |
|---|---|
| Covered in the listed scenario | 76 |
| Shown at process level only: system key stores on macOS, on Linux and Windows, and on Android | 3 |
| Deliberately closed: bare magnet on the public network with forced encryption or anonymity, and WebSeed payload with automatic port mapping | 2 |
| Waiting for a real device: iOS data protection key store | 1 |
| Total | 82 |

## Limits of these results

- Public network access was verified in an isolated network with the same address registry, not on
  the open internet. It stays off by default.
- Recovery after host and writer died together holds only for hosts that can survey exits
  independently. The tests use a supervising parent process. An app that restarts itself has not
  shown such a survey yet.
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
