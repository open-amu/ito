# The profile owns its source key versions

**Decision.** [ProfileOptions](../../crates/ito-profile/src/options.rs) selects a store.
[Add](../../crates/ito-runtime/src/files/add.rs) asks for a write version only for an
authorized nonempty batch after reservation. Verifying a receipt, reading a tracker,
opening a database or restoring an older backup never creates a key. A reader needs
only the replay slot and the encryption versions authenticated in the old envelopes.

Explicit rotation and sourced additions share one [admission](../../crates/ito-runtime/src/scheduler/metainfo.rs).
Take it before reading the version. An admitted caller keeps the profile open until
return. No mutex or transaction spans a credential operation. The original admission
checks the current grant again after sealing, even on a late provider reply.

1. [Reserve](../../adapters/ito-sqlite/src/keys.rs) a random positive 63-bit version
   in the current history. Replacing a pending reservation invalidates its caller.
   Random allocation avoids a deterministic collision with post-backup slots.
   Insert-only storage refuses a real collision.
2. Only a history with no restore, no earlier publication and no source headers of
   either kind can provision a replay key. An interruption can leave it present.
   Load it if present. Never replace a slot. A restore may predate a displaced
   branch's first use of the key. Require the original replay slot after restore
   even when the backup has no sources. A profile restored without ever having
   keys can still work locally. A fresh profile can admit sourced work.
3. [Insert](../../crates/ito-profile/src/shared/keys.rs) a new encryption slot.
   A missing reply can leave an orphan. Never adopt or delete it. Publish only
   a confirmed insertion for the same reservation, previous version and history.
   Keep that reservation on Busy. After an unknown commit inspect the published
   version once. Report uncertainty if it cannot be proved.
4. A backup retains its own active version. Restore discards its pending reservation.
   No rotation rewrites ciphertext, receipts or tags. Keep prior keys as long as
   a live task, a released receipt or a backup can need them.

**Platforms.** Keep the macOS chain explicit. Use the default unlocked Linux
collection with a stable private per-user session directory, DPAPI next to the
Windows database and the iOS data protection keychain. Use the application's
Android context for the keystore and verifier independently. Desktop selection
never unlocks a collection. An explicit provider overrides the platform store.

**Rejected.** A host-selected number puts crash recovery on the caller. Inferring
a write version from an old ciphertext gives unauthenticated data authority.
Recreating a missing replay key breaks retry checks even after release.

**Revisit** if selective expiry becomes part of backup or task retention.
Keep the [interruption checks](../evidence/profile-defaults.md).
