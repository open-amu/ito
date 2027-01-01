# Snapshots and subscriptions

## Entry

- The [managed subscription](../../crates/ito-profile/src/subscription.rs) holds its grant
  independently of the client. The [example](../../crates/ito-profile/examples/managed_profile.rs)
  consumes owned `ListUpdate` values. See the [decision](../decisions/list-updates.md).
- [Watch](../../crates/ito-runtime/src/watch.rs) serves borrowed and shared stores.
  [WatchStore](../../crates/ito-ports/src/watch.rs) defines the authorized reads.
  [SQLite](../../adapters/ito-sqlite/src/watch.rs) checks the grant and retained position.
  [Retention](../../adapters/ito-sqlite/src/watch/retention.rs) removes a contiguous prefix only.
- [Settings events](../../adapters/ito-sqlite/src/watch/event/setting.rs)
  check the digest of the public projection at the edit, even at the retention boundary.
  [Tracker domains and connected peers](task-management.md) remain separate on-demand reads.

## First pull and expiration

1. [Reservation](../../crates/ito-runtime/src/watch/subscription/reservation.rs) binds a
   stream slot, filter, scope, cancellation and scan limit. Rebuilding transfers these
   from the old stream, discarding its queue. A busy retry never waits with partial pages.
2. [Build the list](../../crates/ito-runtime/src/watch/subscription/reservation/pages.rs)
   directly into the result vector, ordered by task ID. Read half-open ranges up to
   4,096 rows per call. Each page and its high water come from one transaction.
   Replay through the final page's position, starting after the first page. Insert
   late creations at any ID. Overwrite only older revisions. Pruning can force a restart.
3. [Managed polling](../../crates/ito-profile/src/subscription/polling.rs) matches
   stable waiting reports by revision and reads transient samples before
   [finishing delivery](../../crates/ito-runtime/src/watch/subscription/reservation/delivery.rs).
   Check the same grant, cursor, cancellation and age again. A second expiration
   can return `Busy`. No partial list escapes to the application.

## Deliver changes

1. Confirm the previous delivery, including an invisible scan. [Runtime polling](../../crates/ito-runtime/src/watch/subscription/polling.rs)
   registers before reading. Wait at most one second, 250 ms with active sessions or
   less at the caller's request. A busy check after queuing retries that batch first.
2. Create [one row per durable revision](../../crates/ito-profile/src/status/reason/recorded.rs).
   [Recorded progress](../decisions/recorded-completion.md) and the completion refer
   to the same seal. [Invalidation](store.md) publishes a new revision without progress.
3. [Parking](../../crates/ito-profile/src/coordinator/parking.rs) publishes up to 64
   [latest observations](../../crates/ito-profile/src/status/recent.rs) per profile,
   including a first idle report after a queued pause. No event or store wakeup.
   [Delivery](../../crates/ito-profile/src/subscription/delivery.rs) limits each stream
   to one sample set per 250 ms. Release the observation lock before reading storage.
4. In one read [check visibility](../../adapters/ito-sqlite/src/watch/status.rs) and
   get the [current projection](../../adapters/ito-sqlite/src/watch/read.rs), even for a
   pruned event. Require the principal, filter, active execution, control version,
   revision and unreleased claim. Defer only the keys ahead of replay. Match the
   final changed row of that task or deliver its current row. Observations may expire.
   Check the [network version](network.md#managed-confirmation) before exposing either
   list. Charge the denial set inline in both row budgets.

## Cancellation and shutdown

[Access](../../crates/ito-profile/src/subscription/access.rs) lends the stream to one
pull at a time. It keeps the prior cursor during a call. An unwind cancels the stream.
No handle mutex spans a store call. Check admission before reporting `Busy` and before
delivery. Set the [shutdown signal](shutdown.md) before waking the store.
A repeatable cancellation drops an idle stream or signals the active caller to
discard results after any running query. Shutdown takes precedence over cancellation.

## Must not break

- [Capacity](../../crates/ito-ports/src/watch/capacity.rs) covers four 1 MiB snapshot
  credits, held through the last check within 30 seconds of the first page. A list
  takes one to four credits by row width. No second retained replica.
- Sixteen streams each reserve 1 MiB. Bound page input, replay queues and managed
  change delivery separately. Managed pulls queue at most one durable batch.
- Join [immutable titles and upload commands](../../adapters/ito-sqlite/src/sources/metainfo/names/titles.rs)
  in pages of 64 with a fresh authorization. Charge the title and fixed-width policy inline.
  Match commands by control version, automatic stops by revision and live samples
  by the exact task and seal. The current revision alone can fall back to
  [durable totals](../../adapters/ito-sqlite/src/checkpoint/files.rs). A
  [later sample](../../crates/ito-profile/src/subscription/polling.rs)
  cannot undo a recorded stop. Keep the final cancellation, grant and age check.
- Borrowed hosts [apply](../../crates/ito-runtime/src/watch/replay.rs) and save even
  empty filtered batches before acknowledging in order. A receipt is no cursor.
  Four batches fit. A fifth disconnects the stream. Resume from the paired view and
  cursor or rebuild after expiration. A timeout cannot reissue an earlier delivery.
- Keep [pruned reads](../../tests/contracts/watch/current.rs) and [disconnected replay](../../tests/contracts/selection/checkpoint/completion.rs)
  consistent. No subscription owns a polling thread.

## Tests

- [Delivery checks](../evidence/list-updates.md), [watch contracts](../../tests/contracts/watch.rs)
  and [concurrent pages](../../tests/contracts/watch/wake/pages.rs).
- [Managed cancellation](../../crates/ito-profile/src/subscription/tests.rs),
  [rebuild](../../crates/ito-profile/src/subscription/tests/replay.rs) and
  [completion](../../crates/ito-profile/src/playback/tests/completion/subscription.rs).
- [Kill after delivery](../../tests/faults/profile/subscription.rs), [crash history](../../tests/faults/checkpoint/history.rs)
  and [replay after shutdown](../../tests/faults/checkpoint/closing/replay.rs).
- [Slow subscriber benchmark](../../bench/network/control/watch.rs) checks retained and pruned histories.
