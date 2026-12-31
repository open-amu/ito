# Linux filesystem replays

**Decision.** Require one core replay job for each of XFS, ext4 and Btrfs.
Retain the ordinary check on the runner filesystem. On each volume, prepare
the same probe and both test workspaces before mounting. Retain all
[ownership checks](../map/tests-and-tools.md#remount-probes), including
the real device sequence, old owner, snapshot and late write controls.
Every job has to succeed even on a draft or a documentation change.

The native job reuses one audited build across the three filesystems.
Within each mounted pass, the profile and contract processes can run
together once the bridge and driver tests finish. Each process owns
its own temporary data and native session table. Both must finish before
the driver-free fixture and mount can be released, including on error.
Each suite still requires its own successful test and ignored-case check.

**Why.** Two sets of serial [replays](../evidence/linux-replays.md)
exhausted the job budgets. Core setup on a fresh runner costs an extra
build per volume but avoids races between loop device reservations.
Repeating the C++ build on every volume would add substantial work.
Keep Windows socket tests in their existing order. They can compete
for the same port between the two protocol binds.

A [shared debug build setting](../../.cargo/config.toml) optimizes only
the bundled SQLite package. It costs time on a fresh build and saves
work during repeated execution of the schema. The measured savings
alone left little room for ordinary differences between runners.
Keep the same SQL, transactions, synchronization and release flags.

**Revisit** if the native suites share a resource across processes, or if
the independent runs no longer fit their job budgets. Keep the complete
per-volume coverage and the same failure conditions.
