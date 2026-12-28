# Retire a writer after a path change

**Decision.** A changed task folder, replaced member or extra link denies ordinary
closure and sealing. It need not block removal or an explicit unsealed retirement.
[Sync the original pins](../../adapters/ito-fs/src/write_handle/managed.rs) and join
writeback before classifying any path failure. A native pause checks the root and
lease and invalidates every transfer audit. A denied final path audit requires a
fresh check of the original root and group lock before reporting `ChangedPaths`.
No sync, join, lease or other I/O error qualifies.

**When the root path names another directory.** The original registration
still owns the group. During a [live operation](../map/profile.md), wait
if the registered directory cannot verify. A separately registered
directory with a different token still fails the comparison. Before
rejecting a choice for denied pins, check the original root again.
Otherwise changing the root during pinning could reject an intact choice.
The original directory must also verify when acquiring the final drain.

**When an audit cannot open a file.** A busy lease lookup can follow a
successful sync if the process has exhausted its file descriptors.
Keep the original group for a later audit. Reopening the lease can also
reveal a different root or lock. [Check the lease separately](../map/files.md)
before counting a denied read or write against the member allowance.
This observation can delay the next attempt. It provides no authority.
Keep unknown I/O and join failures final. [Space exhaustion](output-space.md) has its own proof.

**During creation.** Even without listeners, interface enumeration can
fail. Check [worker alerts](../map/native-bridge.md#must-not-break) before
dispatch or a failed reservation can become an unknown creation.
A relative save path makes libtorrent resolve
the working directory after the send grant. On Unix this can need a
descriptor even though the [managed disk](../map/native-bridge.md)
ignores the path. Use an absolute placeholder there. A rejection would
end inventory for a creation whose effect is unknown. Keep generic
load failures uncertain. Only [proof of non-execution](../map/delivery.md)
can return an uncertain attempt to pending.

**During ordinary transfer.** A refused first flush can end the disk
worker before it has any selected files. A subsequent generic native
failure loses the reason for retirement. Preserve the interruption
on the original binding from the first observation, including a busy
audit or a denial while the root or group lock cannot be verified.
Keep a denied member distinct when the lease verifies. A successful
later audit permits retirement without a seal. It cannot authorize
another attempt at the original write.

**When the root is unavailable.** Keep the registration. A pause already
sent can wait for its [original flush](../map/native-bridge.md). The same
request has no data and only a successful sync can acknowledge it.
A reset can also pause the picker. If a [granted selection](../map/selection.md)
loses the root during installation, keep the original candidate fenced.
Reissuing priority changes would repeat the grant. A superseding stop
must close the uninstalled group before reporting its writer count.
For a changed candidate path, check the root and lease after syncing the
unused pins. Before a native reset or priority change, the [exchange](../map/selection.md)
can refuse without losing the old group. A second fallible installation
audit after acceptance could leave the grant permanently unresolved.
Failures after the picker changes still cannot prove non-application.
A short file and a missing root both report unavailability. Audit the
group and retry once if it verifies. The root may have returned during
the audit. On [restart](../map/checkpoint-and-restart.md), audit a second
unavailable read too. Either audit failure keeps the cursor on this piece.
Further reads on verified pins could hide a truncated file.
Before reset a failed copy leaves the previous picker usable. After
reset the picker is empty and the installed group belongs to the writer.
After reset, a busy read can back off without repeating a write or submission.
After reset a temporarily moved or hard-linked payload can deny every
remaining read before the name returns. Keep the [current piece](../map/selection.md)
fenced for up to seven retries on the original pins. With uninterrupted
[backoff](../../drivers/ito-libtorrent/src/backend/audit.rs) this spans
just over a second. Share the allowance across the entire choice so a
permanent loss cannot impose a delay per piece. Each attempt reads from
scratch. Invalidate the cached path check on each contributing pin first.
Otherwise a displaced file can be readable until the first native write
or read ticket, when the owner can no longer retry the submission.
Auditing the entire group here would charge each piece for unrelated
files and let one absent member hide other readable pieces. Removal can
supersede the change while waiting.
Skip a consumed candidate on a denied or short read and verify the rest.
Failing the entire action here would also poison a later stop even after
the writer joined. Keep sync, write and native errors separate.
A failed write or initial flush ends the native disk worker. Keep its
cause, join it once and require unsealed retirement or removal. If the
root vanishes during the last audit, retain the original pins until a
fresh audit, including the group lease, succeeds. Return the registration
only after the owner joins. Cancellation supplies no proof.

**A pending native ticket after submission.** A path can still change
between a retained read and a native read, write or flush. Answering
with a failure ends the disk worker before it can inspect the choice.
During paused verification, keep [one request](../map/native-bridge.md)
pending on the installed pins across owner turns. Wait out a busy audit
or unverified lease without spending the separate seven retries shared by denied native
reads and writes. For an unavailable read, audit the group as for the
retained read. If the root has returned, the group audit can still
report a denied member. Allow one fresh read after either a successful
or a denied member audit. A denied member read spends the path allowance.
Never defer a failed write syscall or an unknown sync this way.

If the path denial persists, keep the failure visible and the selection
unanswered. A [separate stop](../map/control.md) can still join the writer
and collect its actual children. Even if the lease becomes unavailable
after the last denied data request, the stop must sync the installed
pins and verify closure under the original lease. An uncertain sync
takes precedence over the earlier denial. Carrying a path denial
into every stop would discard independent closure evidence. Never
apply this exception to an unused candidate, uncertain write, failed
sync or failed closure. Disconnect cannot grant a stop. Request removal
before closing the profile, since close accepts no new commands.

**When the disk worker is still running.** A deferred checkpoint says
nothing about a displaced file. Waiting for the next sample can stall
the task for thirty seconds. On a blocked running choice let the same
[owner](../map/driver.md) check the original pins, then flush and audit
them. Clear the blocker only on success. Preserve the sampling interval
and require a fresh route review before allowing transfer.

**Automatic handoff after a denied write.** A failed disk worker cannot
resume on its own. Before automatically carrying the same selection,
require a [fresh audit](../map/profile.md) of the original pins.
Checking the root alone can dispatch the successor
while a payload is still displaced and cause the inherited choice to be
rejected. Explicit close, removal and yielding a slot still have their
own closure requirements. A [parked successor](../map/scheduler.md) that
still reports the same file blocker checks the inherited payloads before
dispatch. A fresh profile can still refuse a permanently lost selection.

If the user has already chosen other files, requiring a missing member
of the previous group to return would strand that new selection. Carry
an unsent choice through unsealed retirement once the root is available.
A grant or outstanding inspection must still settle on the original
binding. Preserve pause and all claims, then check the new selection
and rehash it on the successor.

**Why.** The children of a task directory cannot attest whether the writer is still
alive. The [driver](../../drivers/ito-libtorrent/src/backend/transfer/retirement.rs)
must stop the original session and its children and close every handle. The host
checks the binding and takes the independent exclusive lease before committing.
A new link cannot keep a stopped writer alive on hosts without process exit proof.

**Rejected.** Retrying a failed write could repeat partial I/O. Completing a
failed pause flush loses the only way to inspect that grant. Treating a changed
file as absent loses the distinction needed by the file audit. Accepting a
generic failure in the driver can hide a failed sync or lost lock. Reusing a
successful capture after a late path change could certify
a group that never passed the final audit. Keep ordinary shutdown strict, retain
the claim on handoff and require fresh admission and a full recheck.

**Open again when** retirement can change files, the group lock moves into
the user-visible tree, or a driver can retain a handle after confirming stop.
