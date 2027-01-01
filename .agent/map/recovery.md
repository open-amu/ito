# Recovery, backups and release

## Entry

- Port: [recovery.rs](../../crates/ito-ports/src/recovery.rs) (`RecoverySurvey`, `RecoveryDriver`), [recovery/store.rs](../../crates/ito-ports/src/recovery/store.rs)
- Runtime: [recovery.rs](../../crates/ito-runtime/src/recovery.rs) (`verify_restore`, `release`), paging in [recovery/page.rs](../../crates/ito-runtime/src/recovery/page.rs)
- Planning: [recovery.rs](../../crates/ito-engine/src/recovery.rs)
- Storage: [recovery.rs](../../adapters/ito-sqlite/src/recovery.rs), [open/backup.rs](../../adapters/ito-sqlite/src/open/backup.rs), [open/activate_backup.rs](../../adapters/ito-sqlite/src/open/activate_backup.rs)
- Managed [review decisions](../decisions/recovery-reviews.md) and [kill evidence](../evidence/recovery-reviews.md)
- [Registration](../../adapters/ito-sqlite/src/process_lock/registration.rs) compares sealed
  root tokens with [outstanding claims](../../adapters/ito-sqlite/src/files/roots.rs).
  On ordinary open, [register additions](../../crates/ito-profile/src/profile/startup.rs)
  only after this check. A vacant directory cannot satisfy an existing claim.

## Owns

What happens after a reopen: unanswered creates become uncertain, pages of tasks are
inspected against their own session, a restored backup stays frozen until a survey of the
whole profile, and a removed task gives up its claim once everything drained.

## Process lifetime lock

[ProcessLock](../../adapters/ito-sqlite/src/process_lock.rs) supports in-process drivers on macOS
arm64, Linux arm64 and x64, and Windows x64 on [local NTFS](../evidence/windows-exit-proof.md). See the [tested scope](../evidence/capabilities.md#process-lifetime-lock)
and [decision and limits on copies](../decisions/exit-needs-independent-proof.md).

1. Under the database lock, [reserve](../../adapters/ito-sqlite/src/process_lock/file.rs) `.ito-life`
   and inspect the [owner record](../../adapters/ito-sqlite/src/process_lock/file/record.rs) before
   SQLite activation or restore. If the previous owner is still alive, even in the same process,
   open returns `Busy` and preserves the record. This holds after a forced unmount drops the lock.
2. [ProcessIdentity](../../adapters/ito-process-sys/src/lib.rs) compares PID and process start. Unix also checks boot.
   [Linux](../../adapters/ito-process-sys/src/linux.rs) checks the PID namespace and the observer's
   `boottime` offset. It uses a process descriptor to distinguish exit from a hidden process.
   [Darwin](../../adapters/ito-process-sys/src/darwin.rs) reads the boot session and uses
   `KERN_PROC_PID` for both start times. [Windows](../../adapters/ito-process-sys/src/windows.rs) compares
   creation FILETIME and polls the same process handle. SQLite decides coverage.
   Only the [Linux record](../../adapters/ito-sqlite/src/process_lock/file/record/linux.rs) can
   accept `Unknown`, with a valid owner from this boot and matching complete [disk observations](../../adapters/ito-volume-sys/src/linux/disk.rs)
   from the locked file. `Alive` always blocks and `Gone` needs no disk observation.
3. After release or process exit, [match the files](../../adapters/ito-sqlite/src/process_lock/file/identity.rs)
   by storage history, parent volume UUID, Btrfs subvolume and both inodes. Compare each file's device
   number with the pinned parent's at open. Keep it out of the stable binding. A mismatch or unsupported
   volume allows open without proof. An I/O failure reading the volume fails the open.
   [Windows](../../adapters/ito-sqlite/src/process_lock/file/windows.rs) binds a single full volume
   serial and both 128-bit file IDs. Only the locking handle can read the locked range.
   Recheck the private parent and resolve both names relative to the
   [pinned directory](../../adapters/ito-sqlite/src/open/file/windows/directory.rs).
4. [Install the stamp](../../adapters/ito-sqlite/src/process_lock/file/stamp.rs) using the
   [database mark](store.md). A missing or mismatched record starts coverage after the highest existing execution.
   Overwrite a complete record without first truncating it. Sync the new owner record and
   directory before [registration](../../adapters/ito-sqlite/src/process_lock/authority.rs).
   Count exact instance and epoch pairs against the [download limit](../decisions/session-slots.md).
   The reserved read-only role has no writer registration or exit proof.
5. The [exit survey](../../adapters/ito-sqlite/src/process_lock/survey.rs) checks exact prior
   eligibility before file I/O and again after it. Only a previously unsettled managed execution
   with its own covered session can qualify. Check both files and the complete record between
   these decisions. A second independent open must conflict on the lock. On Windows it requires
   a fresh checked walk from the drive root.
6. [Handoff](../../adapters/ito-sqlite/src/process_lock/close.rs) records release after certified
   [shutdown](shutdown.md) and return of all registrations. A failed startup may cancel after closing
   the store only if it never registered a session. On Windows, obtain flush rights on the
   pinned parent before writing release, then flush the file and directory in that order.
   On Unix the [last reference](../../adapters/ito-sqlite/src/process_lock/file/handoff.rs)
   hands off the [host lock](../../adapters/ito-volume-sys/src/host_lock.rs) only after
   successful release or while still unactivated. An acquiring process can unlock
   despite a child waiting to exec. An inherited guard cannot unlock for its parent.

## Managed confirmations

- [Client](../../crates/ito-profile/src/client.rs) → [exit review](../../adapters/ito-sqlite/src/process_lock/authority/review.rs).
  Only a once-inconclusive observation with an intact prior binding can be checked again.
  Keep the new floor even on success. Confirm the exact attempt only after observing exit
  and committing its [diagnostic](../../adapters/ito-sqlite/migrations/047_exit_reviews.sql).
  The diagnostic alone cannot restore eligibility. Ordinary settlement checks still apply.
- [Restore](../../adapters/ito-sqlite/src/open/restore.rs) requires already registered roots.
  Check claims in the backup. A readable omitted claim in the
  [displaced store](../../adapters/ito-sqlite/src/open/restore/displaced.rs)
  also vetoes replacement. To support a managed review, capture an independent
  [inventory](../../adapters/ito-sqlite/src/open/restore/inventory.rs) before moving
  either original file. Require the released pair, clean marker and no unsettled writers.
  The [profile](../../crates/ito-profile/src/profile/restore.rs) checks the new lock,
  [physical groups](../../adapters/ito-fs/src/root/inventory.rs) across all roots and
  the watermark on both calls. Only the verification transaction can clear the whole barrier.

## Must not break

- Recovery never issues a create to replace a missing answer.
- Store closure, abandoned guards and inherited descriptors must never create a false exit.
  The [successor and custody checks](checkpoint-and-restart.md) remain mandatory after a positive survey.
- One blocked session does not stall other tasks in the page.
- Restoring rotates the store epoch. An old epoch cannot confirm anything in the new one.
- `verify_restore` needs a complete independent survey that matches history and watermark.
  One unexplained writer keeps every hold. A `None` survey means unknown.
- Release keeps the tombstone, receipts and user files. `false` means nothing was released now.
- A copied backup is isolated: it opens only in restore mode, and never by editing its version.
- [Windows publication](../../adapters/ito-sqlite/src/open/backup/windows.rs) closes the
  checked copy, syncs it and renames without replacement before flushing the pinned parent.
  A failed final flush leaves the copy in place with an unknown durability outcome.

## Tests

- [Unobservable owner and kill boundaries](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/review.rs)
- [Prior and later tasks](../../tests/contracts/libtorrent/profile/restore.rs), [interrupted confirmation](../../tests/faults/profile/restore.rs)
- [recovery.rs](../../tests/contracts/recovery.rs), [restore.rs](../../tests/contracts/restore.rs)
- [Windows backup and restore](../../tests/platform/windows/sqlite/backup.rs), [failure boundaries](../../adapters/ito-sqlite/src/open/backup/windows/tests.rs)
- Crash: [restart.rs](../../tests/faults/restart.rs), [lost_writer/restore.rs](../../tests/faults/lost_writer/restore.rs), [open/tests/interruption.rs](../../adapters/ito-sqlite/src/open/tests/interruption.rs)
- [Process handoff](../../tests/faults/managed/process_lock.rs), [inherited description](../../adapters/ito-sqlite/src/process_lock/file/tests/unix.rs), [clean close](../../adapters/ito-sqlite/src/process_lock/tests.rs)
- [Process identity and PID reuse](../../adapters/ito-process-sys/src/tests.rs),
  [Linux process visibility](../../adapters/ito-process-sys/src/linux/tests.rs),
  [Darwin process states](../../adapters/ito-process-sys/src/darwin/tests.rs),
  [Windows process objects](../../adapters/ito-process-sys/src/windows/tests.rs),
  [locked Windows record](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/windows.rs),
  [device changes and lock loss](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen.rs),
  [file and volume identities](../../adapters/ito-sqlite/src/process_lock/file/identity/tests.rs)
- [Copies and lost coverage](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/coverage.rs),
  [kills during open](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/interruptions.rs),
  [remount probes](tests-and-tools.md#remount-probes).
  The Unix same-owner test isolates descriptor loss from concurrent forks. One inherited
  reference must block a fresh lock until its last close. The live PID still forbids reopen.
  [Handoff tests](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/handoff.rs)
  distinguish descriptor loss from deliberate release across a concurrent fork.
  See the [reproduction](../evidence/linux-exit-proof.md#concurrent-child-startup).
- [Linux disk fixtures](../../adapters/ito-volume-sys/src/linux/disk/tests.rs),
  [disk and process decisions](../../adapters/ito-sqlite/src/process_lock/file/record/linux/tests.rs)
- [Killed successor after clean shutdown](../../tests/faults/managed/process_lock/successor.rs), [legacy and drained exclusions](../../tests/faults/managed/process_lock/handoff.rs)
