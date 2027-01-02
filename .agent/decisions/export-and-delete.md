# Commit each file change before issuing it

A database commit and a directory change can survive independently. Keep a
durable record for each file, then inspect the original and new names under
fresh custody. A lost reply grants no second attempt. See the
[code map](../map/export-and-delete.md) and [evidence](../evidence/export-and-delete.md).

## Keep the source in place

The writer, any readers and a later recheck still need the same original.
Export one complete selected file through [verified playback](no-direct-reads.md).
A live writer supplies bytes. A direct reader can also use a data clone on a
capable volume. The clone saves writes, but the copy still needs a digest from
the verified stream and an independent readback. The input and output must have
distinct identities. A byte count, a copied stamp or a successful rename alone
cannot establish readability.

Within a task, bind each destination spelling to one file. Store separate digests
of the spelling and physical parent so a replaced directory cannot redirect a replay.
Use a single [private sibling](../../adapters/ito-fs/src/export.rs) for equivalent
leaf names in that parent. A new random name per retry could leave unbounded
copies after a crash. Only the current unfinished allocation may discard itself.
A sealed or unrecognized residue can therefore block the destination.

Commit `Prepared` after inspection. On replay, read the same source again under
a current grant before committing `Publishing`. Spending the rename right first
means a crash just before the call can leave a private copy and a conflict.
Retrying could publish a second time if another program moved a published file
back. Require [atomic no-replace](../../adapters/ito-fs/src/os/publish.rs) in the
destination directory. A check followed by an ordinary replacing rename would
lose a competing file. The Unix adapter reports `Unavailable` for an unsupported
rename and keeps the original. Confirm `Published` by fresh observation,
including after task release. Each later request inspects the result again.

## Separate consent from file custody

An ordinary removal grants cleanup of the two managed support files. Deleting
payloads requires [owner confirmation](../../crates/ito-profile/src/profile/deletion.rs)
of the complete allocation list and control version. Selection alone omits files
the user deselected. A later directory scan could include new files. Record
consent with the removal receipt and bind it to the accepting execution, scope
and store epoch. A repeated removal cannot add consent. A new client grant
cannot redirect accepted work. A generic receipt cannot confirm the
consent tag and exact inventory. Require the original review to resolve
an uncertain reply. Only its count and ordered member digest need to enter
the writer. Compare the saved allocations and the resulting queue in order.

After release the database drops saved names. Retain the component digests,
file and parent identities and claim token so the worker can check the exact
allocation. A [recognized rename](saved-files.md) can still be a different
spelling from the one the owner confirmed. Skip that member. Never delete a tree.

Require release and a fresh exclusive drain for each member. Move only to a
private slot, verify again, then erase there. Unix lacks conditional unlink
by inode. This relies on a private directory and cooperating locks. Windows
uses [relative handles](../../adapters/ito-winfs-sys/src/open/deletion.rs).
Only a definite refusal permits returning to the prior phase. Reporting
`Removed` requires both a successful erase reply and verified absence under the
same drain. Absence after a crash cannot say who removed the file.

## Keep evidence needed by older backups

Retain each group lease file and stamped task directory after cleanup. The
[lease record](../../adapters/ito-fs/src/guard.rs) binds the original lock object
and ordered manifest. Recreating its name could hide an open descriptor.
[Restore](recovery-reviews.md) checks the complete directory and lease inventory,
including released tasks and groups created after the backup. Removing either
entry would also prevent a clean survey of the older history.

Restoring changes the epoch. Suspend all prior publication and deletion rights.
Expose unresolved old cleanup as `Unknown` and preserve terminal observations.
An older backup can still refer to support files already cleaned. Keep missing
or foreign members unusable and allow removal and a fresh addition.

Reconsider reclaiming the lease and directory when an independent restore
record can prove retirement of the exact group across all retained histories,
including a crash during reclamation.
