# Recovery, backups and release

## Entry

- Port: [recovery.rs](../../crates/ito-ports/src/recovery.rs) (`RecoverySurvey`, `RecoveryDriver`), [recovery/store.rs](../../crates/ito-ports/src/recovery/store.rs)
- Runtime: [recovery.rs](../../crates/ito-runtime/src/recovery.rs) (`verify_restore`, `release`), paging in [recovery/page.rs](../../crates/ito-runtime/src/recovery/page.rs)
- Planning: [recovery.rs](../../crates/ito-engine/src/recovery.rs)
- Storage: [recovery.rs](../../adapters/ito-sqlite/src/recovery.rs), [open/backup.rs](../../adapters/ito-sqlite/src/open/backup.rs), [open/activate_backup.rs](../../adapters/ito-sqlite/src/open/activate_backup.rs)

## Owns

What happens after a reopen: unanswered creates become uncertain, pages of tasks are
inspected against their own session, a restored backup stays frozen until a survey of the
whole profile, and a removed task gives up its claim once everything drained.

## Must not break

- Recovery never issues a create to replace a missing answer.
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

- [recovery.rs](../../tests/contracts/recovery.rs), [restore.rs](../../tests/contracts/restore.rs)
- [Windows backup and restore](../../tests/platform/windows/sqlite/backup.rs), [failure boundaries](../../adapters/ito-sqlite/src/open/backup/windows/tests.rs)
- Crash: [restart.rs](../../tests/faults/restart.rs), [lost_writer/restore.rs](../../tests/faults/lost_writer/restore.rs), [open/tests/interruption.rs](../../adapters/ito-sqlite/src/open/tests/interruption.rs)
