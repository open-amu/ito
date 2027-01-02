# Rotate handles under continuous group custody

**Initial experiment.** Use the existing [disk path](../../adapters/ito-fs/src/write_handle/positioned.rs)
to measure a second block written immediately after the first. The normal
arm retains its audit allowance. In the other arm discard only that
allowance before timing the second write. Both keep the writer, its
group lock and the original pin. Both check the handle, sync and audit
on detach, reacquire the original members and verify every byte.

The [probe](../../bench/file_io/reopen.rs) allocates 256 or 2,000 names
in one task, in disjoint groups of 128. Count preparation, fresh pins,
installation, the two blocks, synchronized detachment and reacquisition
separately. A path audit on an existing pin and a new locked data handle
have different access rights and lifetimes.

**Why.** The [original implementation](../../docs/plans/sessions-and-seeding/many-files.md)
retained all selected descriptors. A single selection of 2,000 could not be
measured before the change. The initial audit experiment cannot predict full
cache replacement cost.

**Rejected.** Neither ordinary unverified file opens nor a synthetic
stat call exercises the name, marker, object and hard-link checks.
Raising the ceiling to benchmark a single writer would skip the
read-only experiment. A dirty member needs a successful sync before
its lock can be surrendered even under disk pressure.

**Decision.** After the [piece work](import-limits.md),
start with ReadGroup, shared by direct playback and verified export.
Prove continuous group locking and renewed identity, owner and link checks
on every open. Use that mechanism for writers. Require successful sync
before eviction and retain every failed dirty pin. Seal only changes.
Open at most 128 files per session on desktop or 32 on mobile. Use this
bound for connection capacity, never a selection or boundary count.
Page durable selection, names, pins and priority verification. Prepare
on first write for nonempty files beyond the first 16 in groups over 256.
Register up to two pages together for smaller groups. Per-file durable
registration on first write slowed the 256-file transfer even with the
same open window. Creation and simultaneous opens are independent.
Keep the lock during first creation. Store the spelling and object token
with a pending inode. Confirm the empty stamped object's native number
under the current claim in a transaction and read it back before writing.
An unknown result requires inspection. Never adopt a foreign occupant
or recreate a confirmed object. Removal never authorizes deleting a
reservation with no confirmed object. A checkpoint audits every change
since the last successful file seal, including parked members. Check
custody of still-open handles from metadata without reopening untouched
files. A hard link on an idle open handle must still prevent sealing.
Pause, explicit checks and final closure audit the entire group.

[Storage pages](../../adapters/ito-sqlite/src/member_pages.rs) contain
128 entries. A transaction commits a complete choice. Retain the
preference operand as one canonical bitmap of at least 32 bytes ending
at the highest nonzero byte. Preserve its execution and selection key
and check every bit against that selection, including after a restart.
Neither completed seeding nor physical Windows timing gates this work.
Windows correctness requires CI.
