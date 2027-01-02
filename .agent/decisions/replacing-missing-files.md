# Replace a missing member only on an explicit recheck

**Decision.** Require a committed request, a verified history and an authorized
claim on an unsent execution. [Retire the old writer](retire-changed-paths.md)
with proof of closure or exit. Hold the group exclusively through inspection,
pinning and commit. Use the current choice or the [never sent choice](saved-files.md).
Keep the user's running or paused intent.

Verify the original parent and search the entire directory for a renamed
member. A matching file number with an unreadable name, link conflict
or indeterminate stamp blocks the group. Distinguish a verified stamp
mismatch on a reused number. Create only missing named
members, exclusively, respecting occupied and reserved names. Keep the
logical claim and checkpoint fingerprint. Give the object a fresh stamp.
Sync file and parent, then pin the entire group.

[`Files::prepare_replacement`](../../crates/ito-runtime/src/files/replacement.rs)
returns one charged `Replacement` for the coordinator to retain while the
store is busy or full. Retry the same lease and claim under the current
grant of the same continuously authorized owner. The managed host records
one owner before inspection. Revocation invalidates reuse even across an
immediate new grant. A different owner, lost pin, edit or shutdown ends
custody too. The [commit](../../adapters/ito-sqlite/src/commit/recheck.rs)
checks the original rows, reads back changes, withdraws coverage and records
one revision atomically. Inspect the snapshot after an uncertain outcome.
Only a fresh scan restores coverage.

**Why.** A missing file may have moved. An inode can be reused, and even
a stamped sibling can be the wrong parent. Check the parent's own token
and the current file stamp so a returning old object cannot supply bytes.
See [evidence](../evidence/replacing-missing-files.md).

**Rejected.** Automatic recreation could duplicate moved files. A crash
before commit can leave an unclaimed file. Never adopt or delete it by
name or stamp. Reuse committed replacements on reopen. Keep the database
and root together during [rollback](saved-files.md).

**Open again when** a durable reservation can identify an interrupted
creation across crashes and restore without granting access to another file.
