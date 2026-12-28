# Snapshots and subscriptions

## Entry

- Managed host: [subscription.rs](../../crates/ito-profile/src/subscription.rs) binds the client grant and closes streams with the profile.
- Port: [watch.rs](../../crates/ito-ports/src/watch.rs) (`WatchStore`)
- Runtime: [watch.rs](../../crates/ito-runtime/src/watch.rs) (`snapshot`, `partition`, `subscribe`, `prune`), [watch/subscription.rs](../../crates/ito-runtime/src/watch/subscription.rs) (`next_batch`, `acknowledge`, `offer`, `samples`)
- Storage: [watch/read.rs](../../adapters/ito-sqlite/src/watch/read.rs), [watch/retention.rs](../../adapters/ito-sqlite/src/watch/retention.rs)

## Owns

An authorized view of tasks, its resumable cursor, bounded delivery to slow clients, and
pruning of old events.

[Current](../../adapters/ito-sqlite/src/watch/read.rs) checks visibility, reads the task and
rebuilds the projection at its actual update sequence, even after [pruning](../../tests/contracts/watch/current.rs).
Both events and snapshots carry the [recorded completion](../decisions/recorded-completion.md).
A [disconnected client](../../tests/contracts/selection/checkpoint/completion.rs) can replay each
revision or rebuild the latest result after pruning.

## Must not break

- A snapshot and its cursor come from one transaction, so no event between them is lost.
- A cursor advances over invisible events too. It belongs to one view, never to a receipt.
- Durable changes are never dropped silently. A slow subscriber is disconnected and resumes from its last acknowledged cursor.
- Samples may be dropped. They carry no cursor.
- Acknowledgements are in order. A wakeup is only a hint, the durable log decides.
- Set the profile close flag before waking the store. The stream checks that flag after
  registration and again before delivering a batch. No polling thread belongs to a subscription.
- Pruning removes a contiguous prefix only.
- Limits: 4 snapshots and 16 subscriptions per profile, 1 MiB each from a 16 MiB budget, 4 unacknowledged batches, 64 samples every 250 ms, 30 seconds per snapshot.

## Tests

- [watch.rs](../../tests/contracts/watch.rs) and `tests/contracts/watch/`
- Crash: [checkpoint/history.rs](../../tests/faults/checkpoint/history.rs)
