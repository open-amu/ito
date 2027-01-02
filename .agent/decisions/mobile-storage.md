# Private storage on Android and iOS

**Decision.** Accept only app-private local storage. The app supplies absolute
paths and keeps the database, sidecars, backups and output in dedicated private
directories. The app and OS sandbox protect the path above each supplied parent.
Keep the parent outside every managed tree. Exclude shared storage and App Groups.

On mobile, [start at that parent](../../adapters/ito-fs/src/os/unix/lineage/mobile.rs).
Open it without following the last link, require effective-user ownership and
deny group or other writes. Hold a shared lock for the lifetime of the lineage.
Check the name against the pin at each audit. Open or create only the final
directory relative to the parent and require the same device. Desktop traversal
still starts at the filesystem root.

[SQLite](../../adapters/ito-sqlite/src/open/file/mobile.rs) checks the parent
before resolving system aliases. The resolved directory must match that pin.
Existing databases, journals and locks must be private single-link regular files
on the same device. This also applies to both sides of a restore and the displaced
profile lock. Keep application paths stable until all handles close.

Keep the [root seal](../../adapters/ito-fs/src/root/owner.rs), independent lock
conflict, stamps and [volume identity](../../adapters/ito-volume-sys/src/lib.rs)
requirements. A denied or unsupported UUID query blocks registration. On mobile
the [process lock](../../adapters/ito-sqlite/src/process_lock.rs) provides no
exit evidence. Keep unresolved writer claims. Call shutdown before suspension
and reopen with the network closed until the app confirms current conditions.

**Why.** The Android sandbox can refuse ancestor opens and volume queries.
Neither mobile platform has a qualified independent process observation.
Actual lock survival and file identities across device restarts remain unverified.

**Rejected.** Falling back to a device number, guessing a UUID, treating a free
lock or user confirmation as proof of exit, or assuming a suspended app keeps
its locks. See [independent exit proof](exit-needs-independent-proof.md).

**Open again when** [device tests](../../docs/plans/mobile-engine.md) demonstrate
stable identity and lock behaviour across suspension, forced termination, app
updates and reboot, with independent evidence that old writes have ended.
