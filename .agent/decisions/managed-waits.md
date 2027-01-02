# Waiting for a managed call

**Decision.** Spend one caller timeout or the profile's ten-second default on admission retries.
Try once with a zero budget. An individual store or file call can take longer.
Use the existing store wakeup between attempts, with the same bounded backoff as opening
an existing profile. Release the refused attempt's edits, reservations and pins before waiting. A fully identified group awaiting
an [addition retry](host-task-id.md) keeps its ordinary memory charge while the input lives. Recheck the grant,
original request, expected control version and current execution on each attempt.

[Export](export-and-delete.md) admits the slot and destination under one
deadline. After admission keep that slot, the target pin and any acquired
reader for the active operation. Each verified read and store step uses
the configured wait budget. Whole-file copying has no fixed duration.
Cancellation interrupts further work. It cannot unpublish a copy.

**Why.** During a paused recheck the retiring writer needs the very edit the next
resume tried to reserve. Waiting with the edit held blocks the only possible progress.
Retry the refusal after dropping it. A concurrent change still wins by control version.
Only an ordinary [open](../../crates/ito-profile/src/profile/startup.rs) retries startup.
Creation can publish before root registration fails. Restore checks registered
roots before replacement but archiving can fail after publication.

Only a refusal or a storage closure can need translation at shutdown. Keep a committed
answer or an unknown result even after closure. A disconnected stream may also return
storage closure while the profile is open. Resume a busy delivery at the unfinished
check because restarting the scan could lose a batch. Unwinding cancels that stream
from its last acknowledged cursor.

A reader keeps the caller, intent and selected file across idle expiry. A replacement
writer must prove readback and recheck independently. Renew custody on successful
delivery only. Allow an expired request to be replaced without sharing a reply channel.

The cancellable owned delivery entry takes the profile closing signal alongside reader
cancellation. Checking either before calling storage leaves a race during revalidation.
Check both at renewal, the point where a copy begins. Borrowed reads and plain
`copy_to` keep their signatures. A separate wrapper would still miss that point.

**Rejected.** A new host queue would compete with the bounded scheduler. Retrying
every storage error could repeat an uncertain operation. Renewing on seek would let a
stream of failed calls retain the guard indefinitely. An idle handle cannot own a pin.

**Open again when** the command identity or the source of verified playback changes.
Keep the [race checks](../evidence/managed-waits.md).
