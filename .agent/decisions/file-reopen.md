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

**Revisit when** [read-only custody](read-only-seeding.md) passes its
gates and the [diagnostic](../evidence/file-reopen.md) has separate
Windows results. Before changing writable selection, prove retained
directory ownership, dirty eviction and recovery, paged selection
and complete priority verification at the manifest limit.
