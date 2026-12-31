# Managed confirmation of exit and restore

**Decision.** Keep the independent [exit proof](exit-needs-independent-proof.md)
and whole-profile survey. A managed host returns plain data for fresh checks
during one opening. Only the exact task and authorization may ask about a
prior holder. Require a new independent observation of exit before recording
confirmation. Keep the changed coverage floor. The diagnostic survives a crash
but cannot authorize settlement on another open.

For in-place restore, account for all sessions and containers while the
clean original and its released lock can still be checked. Include later
tasks without adopting their files. Revalidate the physical inventory,
restored history and initial watermark on return. Keep the barrier when
the [review](../map/recovery.md#managed-confirmations) cannot be reproduced.

**Why.** A lock identifies the last holder, who may have inherited an
obligation. A backup omits later writers. Even a release can follow
cancelled startup without a clean shutdown. A small bounded inventory is
sufficient for some clean originals and leaves larger histories frozen.

**Rejected.** A user acknowledgement, timeout, empty list or repeated
open supplies no missing evidence. Reusing a diagnostic could bypass
a later break in custody. An independent low-level host can continue
to supply its own complete survey.

**Open again when** durable independent evidence covers every dispatch
and outstanding call across a change of volume or opening. Preserve the
[interruption checks](../evidence/recovery-reviews.md).
