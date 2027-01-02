# Playback across writer handoffs

## Entry

- Managed host: [ProfileClient::open_reader](../../crates/ito-profile/src/playback/open.rs), [PlaybackReader::read_at](../../crates/ito-profile/src/playback/reader.rs) and the [per-task worker](../../crates/ito-profile/src/playback/worker.rs)
- Port: [playback.rs](../../crates/ito-ports/src/playback.rs) (`PlaybackDriver`), [playback/store.rs](../../crates/ito-ports/src/playback/store.rs) (`PlaybackStore`)
- Runtime: `Files::playback` returns [Playback](../../crates/ito-runtime/src/playback.rs). Calls: `open`, `seek`, `poll`, `cancel`, `close_reader`, `recheck_direct`, `close`. Piece sharing is in [playback/demand.rs](../../crates/ito-runtime/src/playback/demand.rs)
- Planning: [playback.rs](../../crates/ito-engine/src/playback.rs) (range limits)
- Storage: [playback.rs](../../adapters/ito-sqlite/src/playback.rs), reuse of the last decision in [playback/decision.rs](../../adapters/ito-sqlite/src/playback/decision.rs)
- Driver: [backend/transfer/playback.rs](../../drivers/ito-libtorrent/src/backend/transfer/playback.rs)
- Bridge: [torrent/reads.hpp](../../native/ito-lt-sys/cpp/torrent/reads.hpp), [torrent/read_reply.hpp](../../native/ito-lt-sys/cpp/torrent/read_reply.hpp), [disk/playback.hpp](../../native/ito-lt-sys/cpp/disk/playback.hpp)

## Path of one read

The [managed reader](../../crates/ito-profile/src/playback/reader.rs) admits one `read_at`
through [delivery](../../crates/ito-profile/src/playback/reader/delivery.rs). A second call returns `Busy` without queuing. Each call has its own
reply channel so a late response cannot reach the next call. The [worker](../../crates/ito-profile/src/playback/worker/lease.rs) discards cancelled seeks and retires each old
ticket before replacing it. One reader has one replaceable request slot and one charged result.

`poll` checks the grant, asks for missing pieces, collects replies, then checks the grant
again before it lends bytes. For a live writer the driver keeps the layout verified by its last full
readback. A light collection is used while that readback is still valid, otherwise the owner
runs the full readback in the same job. A small piece uses a read alert. A [streamed request](../../native/ito-lt-sys/cpp/torrent/stream.hpp) checks possession around a disk job that verifies the piece and reads the requested blocks again. All three readers share [block verification](../../native/ito-lt-sys/cpp/disk/block_proof.hpp).

## A sealed selection without a writer

[The grant](../../adapters/ito-sqlite/src/playback/direct.rs) requires inherited coverage for every piece of the requested file in
an unsent execution, not just version one. The [same opener](../../crates/ito-runtime/src/files/reader.rs)
takes a [writer or direct input](../../crates/ito-runtime/src/playback/input.rs), the latter with the [direct verifier](../../drivers/ito-libtorrent/src/sources/pieces.rs).
[Direct playback](../../crates/ito-runtime/src/playback/direct.rs) acquires the shared
[file group](../../adapters/ito-fs/src/read_group.rs) then rechecks the grant. The worker reads
one piece per turn through the [writer's layout](../../crates/ito-ports/src/files/routing.rs).
No native requests are outstanding. The last close releases pins, one cached piece and proof material.
Each [physical read](../../adapters/ito-fs/src/read_group.rs) audits its own path. Audit the whole
group at the start of a window, before reporting damage and before every loan, including repeated
polls. The [queue](../../crates/ito-profile/src/playback/wake/queue.rs) keeps the original deadline
when a writer hands the remaining calls to direct playback.

[Invalidation](../../adapters/ito-sqlite/src/commit/invalidation.rs) withdraws completion on
contradicted bytes, including a short physical slice of an audited file. The
[worker](../../crates/ito-profile/src/playback/worker/direct.rs) signals all pending readers.
A running task can repair after releasing the locks. A paused one reports the damaged piece.
An unavailable root preserves the result. Keep a missing file visible until a successful audit.
The [coordinator](../../crates/ito-profile/src/playback/direct.rs) joins direct workers at shutdown.

## Rechecking a sealed selection

[Admission](../../crates/ito-profile/src/playback/worker/admission.rs) uses the same group and registration
for an active reader or a requested check under the same authority and control version.
[The worker](../../crates/ito-profile/src/playback/worker/direct/recheck.rs) reports progress and
services readers between [fresh piece checks](../../crates/ito-runtime/src/playback/direct/recheck.rs).
Walk the selected spans once. Verify each piece under a grant for a file it covers,
even when another reader just cached those bytes. A shortened or damaged piece uses the same
[withdrawal path](../../crates/ito-runtime/src/playback/direct/verify.rs) as playback.
Check the full grant and pins again immediately before the [success commit](../../adapters/ito-sqlite/src/commit/recheck.rs).
A missing member requires the group to close before [exclusive replacement](../../crates/ito-profile/src/coordinator/admission/recheck.rs).

## Cancel a managed reader

`PlaybackReader::cancel` disconnects that reader and interrupts its pending reply.
Repeated calls are harmless. Drop does the same. Neither waits for the [worker](../../crates/ito-profile/src/playback/worker.rs)
to release the physical guard. Notify the shared [`PlaybackWake`](../../crates/ito-profile/src/playback/wake.rs)
without closing it so other readers of the same piece can continue. Group closure
interrupts all registered waits through weak references to the reply senders.

The [delivery check](../../crates/ito-runtime/src/playback/owned.rs) lets the database read
finish and checks cancellation before copying. A copy in progress completes normally.
`Cancelled` ends one reader at the application's request. `ReaderClosed` indicates
a lost intent or an unusable reader. A successful copy renews the [lease](../../crates/ito-runtime/src/playback/lease.rs).
After idle expiry, validate the original caller, intent and file against the current source within the read deadline. [Shutdown](shutdown.md) ends profile admission
and returns `Closed` to waiting readers.

## Must not break

- Live writers require a read alert or a possession-fenced stream. For writerless delivery follow [behaviour](../rules/behaviour.md#playback). See [no-direct-reads](../decisions/no-direct-reads.md).
- A missing piece gets an unflagged deadline. Reset it and restore the [file priority](task-management.md) on
  cancellation or possession. A held piece uses one read slot until delivery or retirement.
- Every delivery rechecks caller, grant, source, control version, selection and file.
- Reused authorization needs the same even writer generation, the same `data_version` in the same read snapshot, and the same scope and coordinates.
- A cancelled read keeps its native slot until a matching reply, or a full readback proves that the disk drained.
- A replaced window generation never wakes its old reader. A pause, reselection or revocation ends old readers.
- A failed rehash marks the piece suspect. The managed [session](../../crates/ito-profile/src/session/transfer.rs)
  inhibits its network, settles outstanding controls and retires the picker. A [new writer](../../crates/ito-profile/src/playback/tests/completion/readback.rs)
  rechecks before accepting playback. Check the [final seal](../../crates/ito-runtime/src/checkpoint/retirement.rs)
  too. The last reader can discover damage and close before a capacity handoff without
  another transfer observation. An [unsealed handoff](../../crates/ito-profile/src/session/retirement.rs)
  also counts a [failed ordinary read](../../crates/ito-profile/src/playback/tests/completion/readback/unreadable.rs)
  if the original pins passed audit at failure. [Parking](../../crates/ito-profile/src/coordinator/parking.rs)
  delays retries for one and two seconds, then suspends this intent after a third damaged
  retirement. Only one minute of healthy, complete samples from the same writer clears
  earlier failures. Slow checks and repairs do not count. A new download intent or reopen resets the limit.
  [Settings edits alone](../../crates/ito-profile/src/coordinator/parking/retry.rs) preserve the count.
- Never fill holes with zeros and never expose neighbouring files.
- [Owned delivery](../../crates/ito-runtime/src/playback/owned.rs) transfers the window's reservation
  with the bytes. Recheck the original grant in storage, then check cancellation immediately
  before copying a queued reply. A copy already in progress finishes.
- The session retains its transfer waiter. It notifies the playback worker after observation and
  joins it before reclaiming the driver. Idle readers must give up their guards on expiry or closure.
- [Worker retirement](../../crates/ito-profile/src/playback/retirement.rs) reports an ordinary error once on
  reopening the live writer. A direct successor checks its own grant after joining. A panic or terminal
  store error blocks direct replacement. A normal join lets removal or shutdown drain the original driver.
- A waiting open protects its confirmation deadline. An active reader of a completed file
  can reacquire directly after retirement, under the same intent and original file.
  [Reader demand](../../crates/ito-profile/src/playback/demand.rs) can reschedule a task after it
  yields or after a [restart](../../crates/ito-profile/src/playback/tests/completion.rs).
  Before registering [priority](scheduler.md), recheck the caller, exact task,
  [effective selection](../../adapters/ito-sqlite/src/playback.rs) and current claim.
  A rechecking binding may request priority only on a registered local writer.
  The inherited default alone refers to predecessor members. A replacement choice
  can reuse version one. A retained file by itself confers no priority.
  Check the [parked report](../../crates/ito-profile/src/coordinator/parking.rs) before registering demand.
  A [blocked open](../../crates/ito-profile/src/coordinator/slots/tests/reader.rs) that needs host action returns
  `StalePlan`. Automatic retries share the opening deadline. Exhaustion returns `Busy`.
  Admission ends the 30-second queue wait. Only a resumed writer starts the
  [fresh opening deadline](../../crates/ito-profile/src/playback/tests/completion/request.rs).
  Each [reader](../../crates/ito-profile/src/playback/reader.rs) owns its renewal
  reference under its cancellation lock. The last cancellation withdraws it before
  returning even if the read stack remains blocked. A panic releases it on unwind.
  [Unusable writers](../../crates/ito-profile/src/coordinator/parking/tests/reader.rs) must still yield.
  Recorded completion alone never authorizes delivery. Every new writer must recheck.

Limits: 8 MiB and 1,024 pieces per window, whole copies up to 4 MiB, 64 MiB of delivery buffers per
profile plus a shared 100 MiB for large proof tables, 8 direct workers per profile, 8 native requests and 8 MiB per session, 30 idle seconds per reader lease.

## Tests

[Direct playback checks and release counts](../evidence/direct-playback.md) cover sealed groups and retirement.
[Direct recheck evidence](../evidence/direct-recheck.md) covers pressure, cancellation and stale results.

- [Sealed tasks](../../crates/ito-profile/src/playback/tests/completion/direct.rs), [resource limits](../../crates/ito-profile/src/playback/tests/completion/direct/limits.rs),
  [formats and repair](../../tests/contracts/libtorrent/playback/direct.rs), [proofs](../../tests/contracts/libtorrent/sources/verification.rs)
  and [process loss](../../tests/faults/profile/steps/direct.rs).

- [Saturated queue](../../native/ito-lt-sys/tests/native/torrent/seek.hpp), [deadlines and cancellation](../../native/ito-lt-sys/tests/native/torrent/playback.hpp), [playback during resumption](../../tests/contracts/libtorrent_peer/wan/managed.rs)
- [Queued replies](../../tests/contracts/selection/windows/owned.rs) and [managed readers](../../tests/contracts/libtorrent/profile/reader.rs)
- [Stalled replies](../../crates/ito-profile/src/playback/tests/waiting.rs) cover cancellation,
  group closure and late replies after timeout.
- [Two readers of one piece](../../crates/ito-profile/src/playback/tests/completion/cancellation.rs)
  check `Busy`, cancellation from another thread, shared delivery and release of charged bytes.
- [Worker results during reopen, removal and shutdown](../../crates/ito-profile/src/playback/tests/exit.rs)
- [selection/playback.rs](../../tests/contracts/selection/playback.rs), [selection/windows.rs](../../tests/contracts/selection/windows.rs) and `tests/contracts/selection/windows/`
- Real driver: [libtorrent/playback.rs](../../tests/contracts/libtorrent/playback.rs), bridge: [playback.rs](../../native/ito-lt-sys/tests/playback.rs)
- Crash: [checkpoint/playback.rs](../../tests/faults/checkpoint/playback.rs)
- [Single read across successive cancellations](../../tests/contracts/libtorrent_peer/resume/controlled.rs) and
  [duplicate payload by window size](../evidence/playback-cancels.md)
- Numbers: [playback-latency](../evidence/playback-latency.md)
- [Managed playback diagnostic](../../bench/network/capacity/profile/download/playback.rs) times the public
  call through the final copy. A fresh writer's payload sample must match all replies from the
  [paced sender](../../bench/network/capacity/paced.py), including late copies.
