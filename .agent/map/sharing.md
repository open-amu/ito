# Uploading and sharing goals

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
- Every uploaded piece is read back and verified first. A bad readback marks it suspect and closes uploads.
- Uploads hold their own permits: 32 blocks of 16 KiB per session. Verified pieces are cached up to 16 MiB and 16 entries.

## Tests

- [libtorrent/checkpoint/sharing.rs](../../tests/contracts/libtorrent/checkpoint/sharing.rs), [libtorrent_peer/seed.rs](../../tests/contracts/libtorrent_peer/seed.rs)
- Crash: [checkpoint/sharing.rs](../../tests/faults/checkpoint/sharing.rs), [checkpoint/seeding.rs](../../tests/faults/checkpoint/seeding.rs)
- Numbers: [seeding](../evidence/seeding.md)
