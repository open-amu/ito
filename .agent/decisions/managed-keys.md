# The profile owns its source key versions

**Decision.** [ProfileOptions](../../crates/ito-profile/src/options.rs) accepts an explicit
provider over the platform default. Use the unlocked default Linux collection with
a stable private per-user session directory, DPAPI beside the Windows database,
the iOS data protection keychain or an explicit macOS chain. Never unlock a collection.
The Android application context supplies the keystore and verifier independently.

[Add](../../crates/ito-runtime/src/files/add.rs) requests a write version only after
reserving an authorized nonempty source batch. [Adding the first tracker](../../crates/ito-profile/src/client/trackers.rs)
to a public task can require keys after input validation. Add, tracker edits
and explicit rotation use the same [admission](../../crates/ito-runtime/src/scheduler/metainfo.rs)
from version lookup through return. Shutdown waits. No host mutex or transaction spans the provider call.
Check the grant again after sealing, including after a late reply.

1. [Reserve](../../adapters/ito-sqlite/src/keys.rs) a random positive 63-bit version in
   this history. A newer reservation invalidates the old one. Insert only into empty slots.
2. Load the replay key if present, including after interruption. Initialize one only
   in the original history with no prior publication or source commitments.
   Check initial and metadata batches and edited trackers. Batch headers
   and receipts for nonempty tracker edits survive erasure of the ciphertext.
3. [Insert](../../crates/ito-profile/src/shared/keys.rs) a new encryption slot. Never
   adopt or delete an orphan after a lost reply. Publish only a confirmed insertion
   for the same reservation, previous version and history. Keep the reservation on
   Busy. After an unknown commit check the active version once. If it cannot prove
   publication, report uncertainty.
4. Restore the backup's active version and discard pending work. Rotation leaves
   ciphertext, tags and receipts intact. Keep keys for live tasks, released receipts
   and backups. Opening, restoring, reading trackers and checking receipts create
   no keys. Reads use the replay key and authenticated historical versions as needed.

**Why.** A backup can predate the displaced branch's first use of keys. Random versions
avoid predictable collisions. After restore require the original replay slot even for
an empty backup. Without it, local work remains possible. A fresh profile can add sources.

**Rejected.** Caller-selected numbers shift recovery to the host. Old ciphertext cannot
authorize a write version. Recreating a lost replay key breaks retry even after release.

**Open again when** task or backup retention requires selective key expiry.
Keep the [interruption checks](../evidence/profile-defaults.md).
