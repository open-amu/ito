# Managed profile

Use the [example](../../crates/ito-profile/examples/managed_profile.rs) for a complete caller.
The [host tests](../../crates/ito-profile/tests/host.rs) use [profile exports](../../crates/ito-profile/src/lib.rs) alone.
[Error actions](../../crates/ito-profile/src/error/action.rs) preserve the original refusal or uncertain outcome.
[Task quotas](../../crates/ito-profile/src/profile/quota.rs) use [claim limits](../../adapters/ito-sqlite/src/quota.rs) under exclusive metainfo admission.
The [profile](../../crates/ito-profile/src/profile.rs) owns one database, [registered roots](task-management.md), one process lock
and one coordinator. [Startup](../../crates/ito-profile/src/profile/startup.rs) distinguishes create, open and restore.
[Shared state](../../crates/ito-profile/src/shared.rs) supplies the same store and scheduler
to every runtime entry. No runtime entry depends on this crate.

Inspect a [torrent](../../crates/ito-profile/src/torrent.rs) before admission. The application owns `ManagedProfile`, `ProfileClient`, [`Subscription`](watch.md) and
[`PlaybackReader`](playback.md), plus [`Export`](export-and-delete.md) for a requested copy. Their methods take `&self`. The [compile-time checks](../../crates/ito-profile/tests/host.rs)
require `Send + Sync + 'static` for these five handles and for each delivered `ListUpdate`. Share a handle
through `Arc` or clone a client to keep its grant. Calling `client` again for the same
principal replaces that grant. Only the profile owns [shutdown](shutdown.md).

[Managed calls](../decisions/managed-waits.md) use [one deadline](../../crates/ito-profile/src/shared/waiting.rs) per admission. Active export streams budget each verified read and store step.
Release the task edit on every attempt. Only a paused recheck can deny resume until retirement.
[Opening](../../crates/ito-profile/src/profile/startup.rs) drops every reservation before retrying a database,
process or root lock. Creation and restore can already have published the database and never retry.
See [the checks](../evidence/managed-waits.md) for deadlines, shutdown and unknown outcomes.

## Read one task

[Task view](../../crates/ito-profile/src/status.rs) joins an [authorized projection](watch.md)
to the session's [latest observation](../../crates/ito-profile/src/session/observation.rs).
[Copy the report](../../crates/ito-profile/src/coordinator/parking.rs) before reading the
projection. A pause can seal and retire the worker during the read. Resolve the copy
against the authorized task after releasing the report lock.
[Interpret activity and discovery separately](../../crates/ito-profile/src/status/reason.rs).
An old execution supplies no rates. Both a query and [subscription delivery](../../crates/ito-profile/src/status/recent.rs)
drop speeds and peer counts on a file or space blocker, or three seconds after the original traffic sample.
A pause must settle every grant. Observe [uploads and goals](sharing.md) separately. Inspect [peers and trackers](task-management.md) only on demand.
[Picker samples](../../crates/ito-runtime/src/checkpoint/picker.rs) carry the observed checkpoint
serial. Show their verified bytes for the same writer and confirmed selection until a new
seal, even across an intent change before the worker wakes. Fall back to recorded progress
during recheck or without a live sample. Rates require the same intent too.

## Follow one task

1. [Addition](commands.md) commits the first selection under the application key.
   [Commands](../../crates/ito-profile/src/client/intent.rs) keep their windows internal.
   [Selection](../../crates/ito-profile/src/client/selection.rs) compares authorized
   membership before changing versions. Only an explicit recheck can repeat a choice.
2. The [coordinator](../../crates/ito-profile/src/coordinator.rs) ranks [session requests](scheduler.md) across all bounded pages.
   [Admission](../../crates/ito-profile/src/coordinator/admission.rs) sees the task and
   restore barrier together. A busy task read leaves the other tasks on that page eligible.
   Skip a queued [completed choice](../decisions/recorded-completion.md) before inspecting
   its files unless a repair or [sharing goal](../../adapters/ito-sqlite/src/checkpoint/sharing.rs)
   needs a picker. [Direct playback](playback.md) holds shared custody without a session
   and the coordinator reaps its workers before admitting a repair. Settle a proven exit first. Without proof the usual restart checks remain.
   For a task needing a picker, probe the base of an inherited choice and, after [yielding on a file blocker](scheduler.md),
   its selected payloads before reserving a free session. Dispatch still takes a fresh lease.
   [Slots](../../crates/ito-profile/src/coordinator/slots.rs) own session handles and
   keep panicked registrations out of circulation. [Parking records](../../crates/ito-profile/src/coordinator/parking.rs)
   keep damage and space holds across [settings edits](../../crates/ito-profile/src/coordinator/parking/retry.rs). A stranded session survives all edits.
   Recheck the intent of stranded tasks after joining and publish worker loss once per version.
   The worker publishes [eligibility to yield](../../crates/ito-profile/src/coordinator/slots/signal.rs)
   for its own execution and intent. Recheck both and [reader demand](playback.md) before retirement.
3. [Registration](../../crates/ito-profile/src/session/registration.rs) checks the actual
   content and session, keeping its slot through a refused metainfo read. If [removal wins before the first read](../../crates/ito-profile/src/coordinator/slots/tests/reading.rs)
   and creation never took effect, return the slot before reserving an
   epoch. The next admission scan can drain and release the group.
   If creation is superseded after registration, return the slot on
   the next turn even with a [busy drain](../../crates/ito-profile/src/coordinator/slots/tests/drain.rs).
   A worker [already closing](../../crates/ito-profile/src/coordinator/slots/tests/close.rs)
   still owns its drain and can wait for the original root to return.
   Admission and registration both [check the current intent](../../crates/ito-profile/src/shared/admission.rs).
   A [startup failure](native-bridge.md#must-not-break) or a [full native table](../../crates/ito-profile/src/coordinator/slots/tests/registration.rs)
   can return an unused registration. Preserve this result through join.
   Defer admission during normal operation. During shutdown, [check the stored task](../../crates/ito-profile/src/coordinator/finish.rs)
   before proceeding to certification. A later driver error cannot use this path.
   A [reservation](../../crates/ito-profile/src/session/reserved.rs)
   can settle an old execution under independent evidence without creating a new writer.
   If a [late edit](../../crates/ito-profile/src/coordinator/slots/tests/registration.rs)
   rules out checkpoint restart and proof is missing, yield to the coordinator.
   It checks for a durable stop before reporting a missing exit proof on removal.
4. The [session](../../crates/ito-profile/src/session.rs) owns the transfer waiter and
   schedules [one action](../../crates/ito-profile/src/session/actions.rs). On a conflict
   [reload or inspect](../../crates/ito-profile/src/session/turn.rs) on the same driver.
   After a [recheck page](../../crates/ito-profile/src/session/actions/tests.rs), reread intent
   immediately even if the last hash is pending. The driver already waited for disk work.
   A user pause interrupts a confirmed scan through [retirement](../../crates/ito-profile/src/session/retirement.rs).
   Wait for the original root before reserving the edit. The next picker starts from zero.
   The [session hold](../../crates/ito-profile/src/session/hold.rs) governs file audits, recheck
   and suspension after a space failure. No control reads the host's status.
   [Blockers](../../crates/ito-profile/src/status/reason.rs) distinguish a
   missing writer after uncertain delivery from a missing network confirmation.
   A recheck alone cannot establish that host conditions prevent transfer.
   If [pause or removal](../../crates/ito-profile/src/coordinator/tests/selection.rs)
   wins before the selection grant, reread on a changed revision only.
   An invalid plan at the same revision still fails.
   A replacement directory before the grant leaves the original session
   waiting on [files](selection.md) without advancing the revision.
   A definite file refusal leaves the session available for another choice or removal.
   While periodic capture is deferred, a running writer blocked on files
   can [check them again](driver.md) without moving the checkpoint deadline.
   On [return](../../crates/ito-profile/src/coordinator/tests/root.rs) clear
   the blocker and require another network review.
   A control waits for the registered root when neither an action nor
   inspection is pending. During observation of a
   pending pause, [check the root](../../crates/ito-profile/src/session/turn.rs)
   before attributing a wait to files. For an [unconfirmed choice](../../crates/ito-profile/src/playback/tests/transfer/selection.rs)
   check after uncertain delivery or inspection. Keep inspection available.
   Queue pressure alone supplies no evidence about the root.
   Under [slot pressure](scheduler.md) a stalled writer can yield if work has settled.
   Before dispatch a root outage leaves the attempt unused. If a disk ticket
   interrupts the worker, keep the registration and [limit new work](../../crates/ito-profile/src/session/work.rs)
   to restriction, inspection, observation and removal. Before automatic handoff
   of the same choice, check the original pins. A [new unsent choice](../../crates/ito-profile/src/playback/tests/transfer/interruption.rs)
   can instead leave a missing payload behind. Require the original root,
   verified closure and an exclusive drain for either handoff.
   [Retirement](../../crates/ito-profile/src/session/retirement.rs) can then proceed
   without waiting for slot pressure. A shutdown deadline cannot replace the writer.
   The [single drain slot](scheduler.md) can wake a retiring writer after a refusal.
   Keep the same closing evidence and reread the successor after an uncertain commit.
   On [output space exhaustion](../decisions/output-space.md), keep a failed
   [transfer](../../crates/ito-profile/src/session/transfer.rs) until a command
   or shutdown. An issued pause can keep inspecting the same pending sync.
   After a confirmed removal stop, a [delayed drain](../../crates/ito-profile/src/coordinator/tests/root/removal.rs)
   can retry release alone even if another directory occupies the root path.
   An outstanding grant still needs inspection
   and bars live [retirement](checkpoint-and-restart.md#retire-one-writer).
   A paused successor can [change its choice repeatedly](selection.md) until dispatch.
   A [network review](../../crates/ito-profile/src/session/network.rs) requires fresh host
   [confirmation and budget allocation](network.md#managed-confirmation). For [ports](../decisions/managed-listening.md) see [network](network.md#changing-the-listening-address). See [announcements](sources-and-trackers.md), [playback](playback.md)
   and [subscriptions](watch.md).
5. The coordinator [certifies shutdown](../../crates/ito-profile/src/coordinator/finish.rs)
   only after sessions and announcement workers have joined. A stale reservation never
   substitutes for proof covering a binding or unanswered create. A caller deadline never
   transfers the lock. See [independent exit](../decisions/exit-needs-independent-proof.md).

## Checks

- [Startup with an injected clock](../../crates/ito-profile/src/profile/startup/tests.rs)
  checks retries, the deadline, release of each lock and immediate return on a wrong profile.
- [Native client operations](../../tests/contracts/libtorrent/profile.rs),
  [startup and shutdown](../../tests/contracts/libtorrent/profile/lifecycle.rs),
  [restore](../../tests/contracts/libtorrent/profile/restore.rs)
- [Kill after commit](../../tests/faults/profile.rs), [one step at a time](../../tests/faults/profile/steps.rs),
  [legacy layout](../../tests/faults/profile/legacy/rejected.rs)
- [Shutdown during admission](../../tests/faults/profile/legacy/close.rs) checks proof refusal, a ninth binding and a ninth unanswered create.
- [Read failures](../../crates/ito-profile/src/coordinator/slots/tests/reading.rs) exercise task isolation and shutdown certification.
- [Capacity and leases](../../crates/ito-profile/src/coordinator/tests.rs),
  [output root return](../../crates/ito-profile/src/coordinator/tests/root.rs),
  [initial flush](../../crates/ito-profile/src/coordinator/tests/root/startup.rs),
  [descriptor exhaustion](../../crates/ito-profile/src/coordinator/tests/root/descriptors.rs),
  [interrupted transfer](../../crates/ito-profile/src/playback/tests/transfer.rs),
  [changed files and reopening](../../tests/contracts/libtorrent/profile/deletion/changed.rs)
