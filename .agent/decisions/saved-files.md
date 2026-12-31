# Keep the admitted name and the observed name separate

**Decision.** A named group has one pinned output root and one hidden directory.
Open the latter under the root on every ordinary group audit. The lease must survive
the loss of the group's private directory. Never infer consent to convert an old
layout from an empty task list. A historical unmanaged test fixture can still register
a private artifact group through the independent host.

The visible object keeps its own token. Its stamp binds the root, task directory
token, parent, file ID, token and native identity without a filename. A directory
also records a digest of its logical component. That extra check prevents reuse
of one task's suffixed directory for a distinct subtree when a later choice adds
files. Keep the first spelling with the claim. Each later allocation reserves those
spellings even if a user vacated one. Store up to 8,192 SHA-256 digests in each of
two temporary selection snapshots. Digests can exclude a spelling, never admit one.

Use one directory at a time. Allocation inspects at most 16,384 entries plus one
overflow check. This leaves room for an entire slot set and prior occupants.
Exclusive creation still decides the race. If the suffix no longer fits under a
near-limit directory, shorten the remaining relative path before creating a file.
A lookup can find a changed leaf in the first 4,096 entries of the original
directory. Reject a copied file, a link, a replacement parent or an unsafe name.
The driver still owns the original pins and never receives a replacement path.

**Why.** A user rename persists in the directory. A second write to a different
database could race another rename or a crash. A listing returns the verified
spelling at observation time. A live writer cannot switch files on this evidence.
Acquire fresh pins after handoff. The [retirement rule](retire-changed-paths.md)
continues to apply if a live path stops matching.

**Before the first priority grant.** Missing files can leave a writer with a
refused choice and no effective fallback. Keep the refusal immutable. Report
the selected IDs with unknown counts. Verify their return, retire the writer
and probe the full group under spare capacity. Use the ordinary dispatch
transaction to inherit the original IDs as version one on a fresh execution.
Recheck the exact refusal and absence of a superseding request under the claim.
On a lost dispatch reply inspect the existing grant. Rebuild the same choice
even after event pruning. Require fresh priority readback and recheck.

**Rejected.** An automatic user command would fabricate a receipt. Resending the
old choice could duplicate a driver call. Inferring the file from the name or
the inode alone could adopt a replacement. A recursive search would accept
changes of parent and would put directory traversal on the control path.

**Rollback.** Keep the old store and private root together. Opening a managed
profile on the earlier layout fails before opening the store. Use separate paths
to create a new profile and add the tasks again. Never downgrade the v17 store
or mix its root with another backup. See [evidence](../evidence/saved-files.md).
