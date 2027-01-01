# Export and deletion

Follow a copy from the [playback grant](playback.md) to publication, or a removal
from the [managed claim](files.md) to the last cleanup result. See the
[decision](../decisions/export-and-delete.md) and [interruption tests](../evidence/export-and-delete.md).

## Export a selected file

1. [ProfileClient and Export](../../crates/ito-profile/src/export.rs) bind the client,
   task, file and absolute spelling. Only `run` opens files. The
   [scheduler](../../crates/ito-runtime/src/scheduler/permit.rs) admits one copy or
   inspection per profile and keeps the permit until the target closes.
   A refused target open returns the slot before the next attempt.
2. [The reader](../../crates/ito-profile/src/playback/reader/export.rs) checks
   completion for that member, the selection, execution and version. Keep the
   original grant through delivery and renew physical custody even at empty EOF.
   [Destination](../../crates/ito-profile/src/export/destination.rs) streams verified
   reads from a writer or a direct reader and forwards cancellation.
3. [ExportTarget](../../adapters/ito-fs/src/export.rs) pins the private parent and
   excludes registered roots and the database directory. [Staging](../../adapters/ito-fs/src/export/stage.rs)
   creates one sibling exclusively. [Cloning](../../adapters/ito-fs/src/os/unix/export.rs)
   still requires the verified stream. Only the unfinished allocation can
   [cancel its own staging file](../../adapters/ito-fs/src/export/stage/cancel.rs).
4. [Runtime](../../crates/ito-runtime/src/export.rs) drives the
   [port](../../crates/ito-ports/src/export.rs) and [plans](../../crates/ito-ports/src/store/plan/export.rs).
   [SQLite](../../adapters/ito-sqlite/src/export.rs) compares the full prior record
   and resolves the playback grant in each preparation and issue transaction.
   [Migration 049](../../adapters/ito-sqlite/migrations/049_exports.sql) binds the
   source, destination digest, parent and copy proof. Keep the independent count
   and the limit of 4,096 records per task even after release.
5. [Publication](../../adapters/ito-fs/src/export/publish.rs) checks both names,
   reopens the file, reads its full digest and rechecks identity after directory
   sync. Only the caller that committed `Publishing` can issue one rename.
   [Reconciliation](../../crates/ito-engine/src/export.rs) decides whether to
   verify the source again, confirm an issued rename or report a fresh result.

## Remove the task and clean individual files

1. [Ordinary removal](../../crates/ito-profile/src/client/intent.rs) leaves payloads
   alone. [Deletion review and confirmation](../../crates/ito-profile/src/profile/deletion.rs)
   require the original client and profile owner. [Runtime](../../crates/ito-runtime/src/deletion.rs)
   uses the existing [removal plan](../../crates/ito-engine/src/commands/remove.rs).
2. [Acceptance](../../adapters/ito-sqlite/src/commit/acceptance.rs) commits removal,
   receipt and [inventory](../../adapters/ito-sqlite/src/deletion/inventory.rs) together.
   [Migration 050](../../adapters/ito-sqlite/migrations/050_deletions.sql) restricts
   internal entries to `edge` and `checkpoint` in the managed manifest.
   Only a fixed-size [consent](../../adapters/ito-sqlite/src/deletion/consent.rs)
   enters the writer. Compare the ordered ledger again in the transaction.
   Check the [grant](../../adapters/ito-sqlite/src/deletion/grant.rs) and every
   [member](../../adapters/ito-sqlite/src/deletion/member.rs) on replay and reopen.
3. [The coordinator](../../crates/ito-profile/src/coordinator/cleanup.rs) visits one released
   member per turn. [Cleanup](../../crates/ito-runtime/src/deletion/cleanup.rs)
   advances the cursor past busy files and drops each exclusive
   [drain](../../adapters/ito-fs/src/guard.rs) before waiting.
   [SQLite](../../adapters/ito-sqlite/src/deletion.rs) rechecks history, release,
   absence of claims, the manifest and the exact [plan](../../crates/ito-ports/src/store/plan/deletion.rs)
   under that drain. The [queue](../../adapters/ito-sqlite/src/deletion/queue.rs)
   advances the member revision on every transition.
4. [Reconciliation](../../crates/ito-engine/src/deletion.rs) uses the durable phase,
   [two locations](../../crates/ito-ports/src/deletion.rs) and the current erase reply.
   [Name resolution](../../adapters/ito-fs/src/root/deletion/names.rs) checks each
   component. [File changes](../../adapters/ito-fs/src/root/deletion.rs) recheck
   both sites after sync. [Unix and Windows operations](../../adapters/ito-fs/src/os/publish.rs)
   never erase the visible name directly.
5. [Restore review](../../crates/ito-profile/src/profile/restore.rs) requires the
   [group inventory](../../adapters/ito-fs/src/root/inventory.rs) including released
   tasks. When dispatch fails before a grant, [the session](../../crates/ito-profile/src/session/turn.rs)
   checks for a superseding intent before reporting a file blocker or failing [shutdown](shutdown.md).
