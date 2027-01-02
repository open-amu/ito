# Linux filesystem replays

**Decision.** Require one core replay job for each of XFS, ext4 and Btrfs.
Retain the ordinary check on the runner filesystem. On each volume, prepare
the same probe and both test workspaces before mounting. Retain all
[ownership checks](../map/tests-and-tools.md#remount-probes), including
the real device sequence, old owner, snapshot and late write controls.
Every job has to succeed even on a draft or a documentation change.

Require a separate Linux job for native replay whenever native is selected.
Precompile the mounted suites on the ordinary filesystem before changing
the temporary directory. Reuse one audited build across all three volumes.
The ordinary Linux debug job retains its own build and isolated WAN trials.
Within each mounted pass, the profile and contract processes can run
together once the bridge and driver tests finish. Each process owns
its own temporary data and native session table. Both must finish before
the driver-free fixture and mount can be released, including on error.
Each suite still requires its own successful test and ignored-case check.

Use that same pair of independent processes for the ordinary Linux
address sanitizer run. Keep the full [arguments and audit](../../tools/native/test_replay.py),
including doctests outside the mounted runs. A [cold build](../evidence/linux-replays.md#address-sanitizer)
can leave less time than the serial suites need even on a single volume.
Keep the same 45 minutes and one audited build. No change to ordinary
debug, release or undefined behavior checks.

**Why.** Two sets of serial [replays](../evidence/linux-replays.md)
exhausted the job budgets. Core setup on a fresh runner costs an extra
build per volume but avoids races between loop device reservations.
Combining the three mounts with WAN verification exhausted the debug
job even after those changes. A second runner costs one more build.
Repeating the C++ build on every volume would add substantial work.
Keep Windows socket tests in their existing order. They can compete
for the same port between the two protocol binds.

A [shared debug build setting](../../.cargo/config.toml) optimizes only
the bundled SQLite package. It costs time on a fresh build and saves
work during repeated execution of the schema. The measured savings
alone left little room for ordinary differences between runners.
Keep the same SQL, transactions, synchronization and release flags.

## Release of the test disk

[Detach](https://man7.org/linux/man-pages/man8/losetup.8.html) can defer
destruction past the command's return. [Settle](https://man7.org/linux/man-pages/man8/udevadm.8.html)
waits for current events. An empty queue can precede the last reader's
close. Use the original ten seconds for both settle and observation of
the backing file on the same visible slot. Never reopen the block device
to check it. Require absence before reuse. A changed image, uncertain
command, inaccessible slot or deadline fails the replay and keeps the
test directory. No second detach, even during cleanup.

**Revisit** if the native suites share a resource across processes, or if
the independent runs no longer fit their job budgets. Keep the complete
per-volume coverage and the same failure conditions.
