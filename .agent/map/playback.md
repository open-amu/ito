# Playback of a confirmed selection

## Entry

- Managed host: [ProfileClient::open_reader](../../crates/ito-profile/src/playback/open.rs), [PlaybackReader::read_at](../../crates/ito-profile/src/playback/reader.rs) and the [per-task worker](../../crates/ito-profile/src/playback/worker.rs)
- Port: [playback.rs](../../crates/ito-ports/src/playback.rs) (`PlaybackDriver`), [playback/store.rs](../../crates/ito-ports/src/playback/store.rs) (`PlaybackStore`)
- Runtime: `Files::playback` returns [Playback](../../crates/ito-runtime/src/playback.rs). Calls: `open`, `seek`, `poll`, `cancel`, `close_reader`, `close`. Piece sharing is in [playback/demand.rs](../../crates/ito-runtime/src/playback/demand.rs)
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
again before it lends bytes. The driver keeps the layout verified by its last full
readback. A light collection is used while that readback is still valid, otherwise the owner
runs the full readback in the same job. Piece data comes from libtorrent's read alert,
which re-enters the managed disk and rehashes the whole piece before delivery.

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
After idle expiry, validate the original caller, intent and file against the current writer within the read deadline. [Shutdown](shutdown.md) ends profile admission
and returns `Closed` to waiting readers.

## Must not break

- Data is delivered from `read_piece_alert` only. Required by [behaviour](../rules/behaviour.md#playback). See [no-direct-reads](../decisions/no-direct-reads.md).
- A missing piece gets an unflagged deadline. Reset it and restore ordinary priority on
  cancellation or possession. A held piece uses exactly one explicit read alert.
- Every delivery rechecks caller, grant, binding, control version, confirmed selection and file.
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
  earlier failures. Slow checks and repairs do not count. A new intent or reopen resets the limit.
- Never fill holes with zeros and never expose neighbouring files.
- [Owned delivery](../../crates/ito-runtime/src/playback/owned.rs) transfers the window's reservation
  with the bytes. Recheck the original grant in storage, then check cancellation immediately
  before copying a queued reply. A copy already in progress finishes.
- The session retains its transfer waiter. It notifies the playback worker after observation and
  joins it before reclaiming the driver. Idle readers must give up their guards on expiry or closure.
- The [registration](../../crates/ito-profile/src/playback.rs) reports an ordinary worker error
  once on the next open. A normal join lets removal or shutdown drain the original driver even
  when a playback cancellation failed. A panic blocks replacement and clean retirement.
- A queued or live reader prevents a completed session from yielding its slot.
  [Reader demand](../../crates/ito-profile/src/playback/demand.rs) can reschedule a task after it
  yields or after a [restart](../../crates/ito-profile/src/playback/tests/completion.rs).
  Check the [parked report](../../crates/ito-profile/src/coordinator/parking.rs) before registering demand.
  A [blocked open](../../crates/ito-profile/src/coordinator/slots/tests/reader.rs) that needs host action returns
  `StalePlan`. Automatic retries share the opening deadline. Exhaustion returns `Busy`.
  Admission ends the 30-second queue wait. Only a resumed writer starts the
  [fresh opening deadline](../../crates/ito-profile/src/playback/tests/completion/request.rs).
  Reacquisition alone must not hold a slot after the last waiting read ends.
  [Unusable writers](../../crates/ito-profile/src/coordinator/parking/tests/reader.rs) must still yield.
  The recorded completion never authorizes delivery or bypasses selection readback and recheck.

Limits: 8 MiB and 1,024 pieces per window, 4 MiB per piece, 64 MiB of delivery buffers per
profile, 8 native requests and 8 MiB per session, 30 idle seconds per reader lease.

## Tests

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
