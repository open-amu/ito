# Managed subscriptions

2026-12-30. Code 5ae4b91c on 211ea25c. These are correctness diagnostics.
No live swarm, device, power cut, RSS, throughput or comparative latency result.

## List and replay

On macOS arm64 run the [managed replay cases](../../crates/ito-profile/src/subscription/tests/replay.rs)
in native release mode, one test thread. Five passed. Two fixtures used 65
unselected tasks each with no payload. One retained the first task's waiting
cause after eviction from the 64 recent reports. The other opened all 16 streams,
read a full list on each, recovered all four temporary credits and recovered
all 16 slots on drop. A fresh sample waited for its own revision. A hidden
change moved only the private position. Pruning before polling and before
confirmation rebuilt on the same sixteenth slot despite a busy first attempt.

| Inline value on this build | Bytes |
|---|---:|
| Projection | 120 |
| TaskStatus | 104 |
| TaskView | 224 |
| 1,024 changed rows plus 64 status rows | 243,712 |

Four 1 MiB credits fit up to 18,724 inline task views by arithmetic. This is
a layout bound. The [capacity checks](../../crates/ito-runtime/src/watch/subscription/reservation/pages/tests.rs)
exercise exact fill and overflow with explicit row widths. Caller-retained results,
allocator overhead and database cache are outside these row counts.

## Slow consumer

Run the release [control benchmark](../../bench/network/control/watch.rs) once
per mode with the [checker](../../bench/network/control/check.py), macOS arm64.
Each run used 100 tasks, 6,000 pause or resume receipts and 30,000 modeled
counter updates. The test uses the underlying runtime and checks current heads,
replay order or expiration, final equality with SQLite and return of every slot.

| History | Pause (s) | Catch-up (ms) | Peak batch | Statuses | Rebuilds |
|---|---:|---:|---:|---:|---:|
| Retained | 60.001 | 10.151 | 128 | 64 | 0 |
| Trimmed | 60.001 | 14.330 | 0 | 0 | 1 |

Catch-up includes different work in each mode. Trimming is timed with rebuilding.
The counters stand in for publication while the consumer is paused.

## Boundaries

- [Process kill](../../tests/faults/profile/subscription.rs) after delivery before
  confirmation, a hidden creation, pause and selection. Both reopens saw one
  authorized task with the exact latest revision. Reauthorization invalidated
  the previous stream. No new task, receipt, event or claim.
- [Real pages](../../tests/contracts/watch/partitions.rs) crossed the single
  snapshot bound. [Controlled interleavings](../../tests/contracts/watch/wake/pages.rs)
  cover smaller IDs arriving late, edits on both sides of a split, expiration
  at 30 seconds, revocation, cancellation, closure and returned credits.
- Linux arm64 Btrfs, isolated unshaped release WAN. 25 checks passed. Ten
  reconnect or reopen traces covered all 12 missing pieces each. No verified
  prefix repeated. Four cancels and one matching replacement on the third open.
- At 5ae4b91c cancelling after a build and before the final check left the
  last slot busy until drop for a runtime caller. At 59d2dedc all 42 watch
  contracts passed on macOS arm64 in debug mode. Cancellation and shutdown
  each returned the sixteenth slot at the failed handoff, before drop.
