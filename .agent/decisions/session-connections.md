# Keep the per-session ceiling independent of disk credits

**Decision.** Keep [16](../../limits/bt_session_connections.inc) as the ceiling
under each [network share](network-budget-shares.md). Apply the [selection rule](../../docs/plans/sessions-and-seeding/queueing.md#单个任务的连接数)
to a balanced [comparison](../evidence/session-connections.md) on one build.
Measure one active session with the independent host so existing native
queue diagnostics stay out of the application interface.

Pause the peer before reading more and before parsing the next message
once 64 writes and hashes are outstanding. Count through callback delivery.
Leave unread bytes in place. Resume only surviving weak waiters after the
last callback, preserving any previous disk notification. Retain the
hard check before picker mutation and the same fixed disk credits.

**Why.** [Short v2 tails](../evidence/receive-pressure.md) invalidate the
old estimate of writes per buffer even at the original ceiling. One
connection can expose many short messages. The only grant within the
required speed band exceeded the memory allowance.

**Rejected.** Increasing the disk budget per connection would spend more
memory without fixing short pieces. Disconnecting at the watermark loses
a usable peer. Averaging memory with playback latency would hide a failed
gate. No experimental database is reused with another build.

**Open again when** representative measurements justify a different
ceiling or the pinned peer decoder changes. Before raising the ceiling,
reconcile the old capped activation through the existing historical
inspection path. Never enlarge a persisted grant on reopen.
