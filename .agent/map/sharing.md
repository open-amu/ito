# Uploading and sharing goals

## Managed path

- [AddOptions](../../crates/ito-profile/src/client/add.rs) sets the initial
  [policy](../../crates/ito-ports/src/sharing/intent.rs). A [change](../../crates/ito-profile/src/client/edit/submit.rs)
  uses the [command planner](../../crates/ito-engine/src/commands/configure_task.rs)
  and [ordinary acceptance](../../adapters/ito-sqlite/src/commit/acceptance.rs).
- Compare the entire [original record](../../adapters/ito-sqlite/src/checkpoint/sharing/intents.rs)
  for a retry. Recheck the grant before returning a receipt. An older driver
  setting cannot override an explicit stop, even after event pruning.
- [Revoke locally](../../crates/ito-profile/src/playback/sharing.rs) with
  the same task edit reservation used by the [worker](../../crates/ito-profile/src/session/network/uploads.rs).
  No registration lock across a driver call. A lost edit reply can still
  require withdrawal. A grant from an old session cannot authorize a send.
- The [first proven stop](../../adapters/ito-sqlite/src/checkpoint/sharing/intents/stop.rs)
  follows either checkpoint entry. Recheck and store it with the seal.
  [Publish](../../crates/ito-profile/src/status/sharing.rs) separately
  from the activity and network rates. See the [decision](../decisions/managed-uploads.md).

## Entry

- Domain: [sharing.rs](../../crates/ito-domain/src/sharing.rs) and its children
- Port: [sharing.rs](../../crates/ito-ports/src/sharing.rs) (`SharingDriver`), [sharing/store.rs](../../crates/ito-ports/src/sharing/store.rs)
- Runtime: [checkpoint/sharing.rs](../../crates/ito-runtime/src/checkpoint/sharing.rs) (`configure_sharing`, `drive_sharing`, `sharing_policy`), assessment in [checkpoint/observe.rs](../../crates/ito-runtime/src/checkpoint/observe.rs) (`sharing`)
- Planning: [sharing.rs](../../crates/ito-engine/src/sharing.rs), [sharing/plan.rs](../../crates/ito-engine/src/sharing/plan.rs)
- Storage: [checkpoint/sharing.rs](../../adapters/ito-sqlite/src/checkpoint/sharing.rs)
- Driver and bridge: [backend/transfer/sharing.rs](../../drivers/ito-libtorrent/src/backend/transfer/sharing.rs), [disk/upload.cpp](../../native/ito-lt-sys/cpp/disk/upload.cpp), [disk/upload_cache.hpp](../../native/ito-lt-sys/cpp/disk/upload_cache.hpp), [torrent/preload.hpp](../../native/ito-lt-sys/cpp/torrent/preload.hpp)

## Owns

Sharing goals, durable upload grants per writer, counters across writers, and the upload path
that rehashes a whole piece before any block leaves.

## Must not break

- Setting a goal never enables uploads. A grant follows a fresh checkpoint serial and can be sent once.
- Pause, reselection, shutdown and restore all revoke. A new writer needs a new grant.
- Unknown intervals stay unknown. Without a reliable denominator the verdict is `HoldForRatio`, never "reached".
- Native counters that go backwards start a new baseline.
- A swarm observation can race ahead of a [failed write](../../drivers/ito-libtorrent/src/backend/transfer/tickets.rs).
  Retain the original disk cause through native withdrawal and repeated
  samples. Leave an uncertain result for its original collector.
- Verify each piece before sending. A hash mismatch or persistent short read marks it suspect.
  A [refused read](../../drivers/ito-libtorrent/src/backend/transfer/tickets/request.rs) closes the grant
  before the empty reply. Preserve the selection and require a new grant after the files return.
- Uploads hold their own permits: 32 blocks of 16 KiB per session. Verified pieces are cached up to 16 MiB and 16 entries.

## Tests

- [libtorrent/checkpoint/sharing.rs](../../tests/contracts/libtorrent/checkpoint/sharing.rs), [libtorrent_peer/seed.rs](../../tests/contracts/libtorrent_peer/seed.rs)
- [Upload refusal, corruption and recovery](../../tests/contracts/libtorrent_peer/swarm/damage.rs)
- Crash: [checkpoint/sharing.rs](../../tests/faults/checkpoint/sharing.rs), [checkpoint/seeding.rs](../../tests/faults/checkpoint/seeding.rs)
- [Managed policy and restart](../../tests/faults/profile/sharing.rs),
  [rollback, pruning and goals](../../tests/contracts/selection/checkpoint/sharing/goals.rs),
  [network and withdrawal](../../crates/ito-profile/src/session/network/tests/start/uploads.rs),
  [real peer](../../tests/contracts/libtorrent_peer/wan/managed/upload.rs)
- Numbers: [managed uploads](../evidence/managed-uploads.md), [seeding](../evidence/seeding.md)
