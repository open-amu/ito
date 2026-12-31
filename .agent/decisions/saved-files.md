# Keep the admitted name and the observed name separate

**Decision.** Reopen the hidden directory under the pinned output root on
each group audit. The lease survives loss of a private task directory.
A stamp binds root, task directory, parent, file ID, object token and
native identity independently of the leaf name. A directory also binds its
logical component to prevent collisions when a later choice adds files.
Always reserve the first spellings. Two temporary snapshots can each
exclude up to 8,192 SHA-256 digests. They cannot grant access.

Allocate in one directory at a time, inspecting at most 16,384 entries
and one overflow check. Shorten before suffixing under a near-limit parent.
Always create exclusively. Find same-parent renames within 4,096 entries.
Reject copies, links, changed parents and unsafe names. A driver keeps its
original pins until [retirement](retire-changed-paths.md). Reserve space
for the root in external paths. If a move makes one too long on Unix,
omit that absolute name while preserving the verified relative identity.
Length alone cannot establish that a file is missing.

Preserve a refusal before a priority grant. Keep the selected IDs visible
without coverage. On return, retire, probe under spare capacity and recheck
the refusal under the current claim. A fresh execution can inherit those IDs
at version one only if no edit superseded them. Resolve lost replies by
inspection. Rebuild across pruning. Require fresh readback and recheck.

**Why.** A directory already persists a rename. Database updates could
race a second rename or a crash. Listing reflects the verified spelling
at observation time. Switching the driver in place could misdirect writes.

**Rejected.** An automatic command fabricates a receipt. Resending an old
choice risks a second action. A recursive search could cross parents and
stall control. A name or inode alone could identify an unrelated object.
Never infer consent to convert a historical layout from an empty task list.

**Rollback.** Keep the old store with its private root. Managed open refuses
the older layout before opening the database. Use separate paths for a new
profile. Never downgrade v17 or mix the root with another backup.

**Open again when** durable evidence permits tracking a change of parent
without weakening [identity checks](../evidence/saved-files.md).
