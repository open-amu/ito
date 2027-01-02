# Measure identity renewal before changing member custody

**Decision.** Use the existing [disk path](../../adapters/ito-fs/src/write_handle/positioned.rs)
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

**Why.** The [production limit](../../docs/plans/sessions-and-seeding/many-files.md)
bounds descriptors and the work needed to prove one complete selection.
A single 2,000-file selection would require changing those guarantees
before measuring. Batch selection at the file port keeps its existing
limit. The audit alone cannot predict full cache replacement cost.

**Rejected.** Neither ordinary unverified file opens nor a synthetic
stat call exercises the name, marker, object and hard-link checks.
Raising the ceiling to benchmark a single writer would skip the
read-only experiment. A dirty member needs a successful sync before
its lock can be surrendered even under disk pressure.

**Order revised by the maintainer.** After the [piece work](import-limits.md),
start with ReadGroup, shared by direct playback and verified export.
Prove continuous group locking and renewed identity, owner and link checks
on every open. Use that mechanism for writers. Require successful sync
before eviction and retain every failed dirty pin. Seal only changes.
Open at most 128 files per session on desktop or 32 on mobile. Use this
bound for connection capacity, never a selection or boundary count.
Page durable selection, names, pins and priority verification. Prepare
on first write or alongside download. Neither completed seeding nor
physical Windows timing gates the work. Windows correctness requires CI.
