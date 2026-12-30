# Snapshots and subscriptions

## Entry

- The [managed subscription](../../crates/ito-profile/src/subscription.rs) holds the original
  grant and can outlive the client. Its `Batch` owns optional durable `Changes` and a vector
  of `StatusUpdate` values. Neither borrows the stream.
- [WatchStore](../../crates/ito-ports/src/watch.rs) defines the durable scans and the visibility check for `StatusKey`.
- [Watch](../../crates/ito-runtime/src/watch.rs) serves both borrowed stores (`subscribe`) and
  shared store and shutdown handles (`subscribe_shared`). Both paths use the same runtime
  [subscription](../../crates/ito-runtime/src/watch/subscription.rs) for polling and acknowledgments.
- [SQLite](../../adapters/ito-sqlite/src/watch.rs) checks authorization and the retained cursor on each read.
  [Retention](../../adapters/ito-sqlite/src/watch/retention.rs) removes a contiguous prefix only.

## Read and replay

[Current](../../adapters/ito-sqlite/src/watch/read.rs) checks visibility, reads the task and
rebuilds the projection at its actual update sequence, even after [pruning](../../tests/contracts/watch/current.rs).
Both events and snapshots expose [recorded selection progress](../decisions/recorded-completion.md)
as `Projection.progress`. Its completion and both byte counts refer to the same revision.
[Invalidating a completed default](store.md) publishes a new revision with no progress.
The stored [checkpoint event](../../adapters/ito-sqlite/src/commit/event.rs) on a ready task
records that withdrawal. It grants no serial or change of intent.
A live observation can advance the displayed bytes without advancing the replay cursor.
A [disconnected client](../../tests/contracts/selection/checkpoint/completion.rs) can replay each
revision or rebuild the latest result after pruning.

## Deliver one batch

1. [Parking](../../crates/ito-profile/src/coordinator/parking.rs) publishes the latest observation per task to `status/recent.rs`.
   `Recent` holds at most 64 tasks per profile. Publishing writes no event and calls no store wakeup.
   Publish the first idle report after a queued pause. On a missing or evicted intent,
   the [host](../../docs/design/subscriptions.md) can fill the gap with one task view.
2. [Runtime polling](../../crates/ito-runtime/src/watch/subscription/polling.rs) registers before reading.
   `poll_batch` queues at most one new durable batch. The [managed caller](../../crates/ito-profile/src/subscription/polling.rs) caps the wait at
   250 ms with live sessions and one second otherwise. A shorter caller timeout wins.
3. Each subscription tracks its last delivery in `subscription/delivery.rs` and can return
   up to 64 statuses every 250 ms. Release the observation lock before checking all keys through
   `visible_statuses` in one store read. The grant, retained cursor, filter, task owner,
   active execution, control version and task revision must still match. A new seal
   supersedes the old sample even on the same writer and intent. Exclude released tasks.
4. `latest_batch` rechecks the grant and last acknowledged cursor. The managed caller shares
   the [immutable rows](../../crates/ito-runtime/src/watch/replay.rs) with the queue. Acknowledgment
   or disconnection releases the queue's copy. The application keeps its own until drop.
   The runtime's own `next_batch` continues to lend durable changes alone.

## Cancel a managed subscription

[`Access`](../../crates/ito-profile/src/subscription/access.rs) moves the stream from `Idle`
to the caller for one poll or acknowledgment. `Active` keeps only the last applied cursor.
On unwind `StreamCall` cancels from that cursor and releases the slot. An unfinished delivery
after a busy visibility check takes priority over the next scan.
No mutex spans a store call. Check profile admission before reporting `Busy` and again
before delivery. Shutdown wins over a racing acknowledgment's storage error.
`last_applied` remains available during the call and after cancellation.

An idle `cancel` or drop releases the queue and its slot immediately. During a call,
`cancel` records the cursor, signals the runtime and wakes the store without waiting.
The active call finishes any queued or running database read, discards the result, keeps
the prior cursor and returns the slot as it exits. Repeated cancellation
is harmless. The managed caller sees `Cancelled` for its stream and `Closed` for [profile shutdown](shutdown.md).

## Must not break

- A snapshot and its cursor come from one transaction, so no event between them is lost.
- [Apply](../../crates/ito-runtime/src/watch/replay.rs) and save even an empty filtered batch
  before acknowledging in order. A receipt or task sequence cannot replace the paired cursor.
- A status can precede replay of its intent. The [host](../../crates/ito-profile/examples/managed_profile.rs)
  matches task and control version. A status alone consumes no durable slot and needs no acknowledgment.
- Four unacknowledged batches fit per stream. A fifth disconnects a slow reader.
  Resume from a saved view and cursor or rebuild after expiration.
- A timeout cannot reissue a delivered batch. Shared streams retain the queue through a busy read.
  Other visibility errors disconnect the stream and preserve `last_applied`.
- Set the shutdown flag before waking the store. The stream checks that flag after
  registration and again before delivering a batch. No polling thread belongs to a subscription.
- [Capacity](../../crates/ito-ports/src/watch/capacity.rs) covers four snapshots with a 30-second
  deadline each and sixteen subscriptions reserving 1 MiB each from a 16 MiB delivery budget.
  Each `Slot` owns a reference to its shared counter and returns its credit exactly once.

## Tests

- [Watch contracts](../../tests/contracts/watch.rs) include `watch/status.rs` for visibility, revocation and ordering.
- [Managed stream tests](../../crates/ito-profile/src/subscription/tests.rs) check independent
  delivery, concurrent calls, interruption and reuse of the sixteenth slot.
- The [managed completion tests](../../crates/ito-profile/src/playback/tests/completion/subscription.rs) cover
  a slow subscriber, an unacknowledged seal, status-only delivery, revocation and shutdown.
- [Crash history](../../tests/faults/checkpoint/history.rs) and [replay after shutdown](../../tests/faults/checkpoint/closing/replay.rs).
- [Slow subscriber benchmark](../../bench/network/control/watch.rs) checks retained and pruned histories.
