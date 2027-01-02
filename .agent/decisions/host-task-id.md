# One application key for one original addition

**Decision.** The application saves a 16-byte UUID before calling
[add](../../crates/ito-profile/src/client/add.rs). Accept every bit pattern.
Match principal and key within the profile. Keep the original receipt through
removal. Repeating a download needs a fresh application key.

Use one verified layout, manifest one local to the execution. Compare both
hybrid hashes, the extracted envelope digest including canonical encoding,
layout, [root identity](task-management.md#placement), ordered source roles
and keyed tag, run intent, [initial sharing policy](managed-uploads.md)
and canonical membership.
Keep All distinct from an explicit set. Ignore unrelated outer keys and
member order. Preserve the first spelling. A key error cannot strip sources.

Pin the group. Commit the pending choice, intent, claims, encrypted batch,
names, key, receipt and event at revision and control version one. Require
priority readback. Verify the original links even after pruning. Replaying
after restore needs a fresh grant.

One add holds the entire metainfo workspace. On a miss it can supersede
its principal's one unfinished internal window without disturbing independent
windows or receipts. Never recycle serials. Preserve a pending reservation
on rollback and discard it on restore. Recheck authority after prompting
and under the group guard. On Busy retain only charged identities. Reacquire
pins before retrying. Drop returns the charge even during shutdown.

**Why.** A killed process or a locked key could strand a quota slot. An
uncertain reply needs the exact original command and grant. Check explicit
versions before coalescing a duplicate. A running retry can wake only its
own suspended writer. [Space recovery](output-space.md) requires retirement.

**Rejected.** Generating the key inside the call loses it on death. Hash
deduplication prevents intentional repeats. Selecting later exposes an empty
task. Never adopt or delete unclaimed files after a failed or interrupted add.

**Open again when** [task management](../../docs/plans/task-management.md)
changes retention. Keep the [interruption and replay tests](../evidence/host-task-id.md).
