# Default connections and physical capacity

**Decision.** The maintainer set [desktop defaults](../../docs/plans/sessions-and-seeding/queueing.md#单个任务的连接数)
of [100 per download](../../crates/ito-domain/src/network/settings/task.rs) and
[500 per profile](../../crates/ito-domain/src/network/settings.rs).
Limit an explicit task request to the [shared maximum](../../limits/bt_session_connections.inc)
of 200. Disable networking until confirmation. Keep both counts editable on
existing writers without a recheck. Use the lesser of the task ceiling and
its [share](network-budget-shares.md). Spare capacity stays unassigned.
Require fresh readback of every contraction before expanding any grant.

## Opening and recovery

Sample free process descriptors after the database and locks are open.
Neither change the soft limit nor assume all slots are available to Ito.
Keep 32 extra for host and storage operations and 16 per possible writer
for native resources, above the [observed baseline](../evidence/managed-profile-status.md).
Allow for old and new pins plus a reader per writer. Reserve at least
one such triple per writer. Count live pins across roots, including
pending groups, before using a third of remaining space for connections.
Budget three hot windows per writer, including a reader and a pending
replacement. Size them by `OPEN_FILES`. Count the two baseline internal
files in the per-writer reserve. After allowing one payload per group and
the initial peer grant, share remaining [credits](../../adapters/ito-fs/src/open_files.rs)
across roots. Shrinking a window rotates descriptors without a reselection.
[File pressure](../map/network-budgets.md#connections) changes the same
versioned divisor and totals through the existing membership batch.
Keep the peak demand of a refused group through that batch. Releasing
partial pins between retries must not hide the need to withdraw peers.
The sample examines at
most 8,192 slots. Leave the request intact and report the smaller total.
A failed sample or no headroom closes the route. Windows lacks a corresponding
soft descriptor ceiling. This is an allowance, not a reservation by the OS.

Use the last issued sequence at [upgrade](../../adapters/ito-sqlite/src/network/cutover.rs)
to distinguish even a closed preparation made under the old ceiling.
Keep old activations at their physical limit for inspection only. No
new binding can spend their share until the old one has withdrawn.
A larger request after restart needs fresh confirmation and a new send.

## Buffers and measurements

One bounded list covers up to 200 live peers. Preserve discovery input
pages of 128 and replay public candidates in checked batches. A failed
second batch cannot turn a partial reply into a completed retry.

Pause the peer before reading more and before parsing the next message
once 64 writes and hashes are outstanding. Count through callback delivery.
Leave unread bytes in place. Resume only surviving weak waiters after the
last callback, preserving any previous disk notification. Retain the
hard check before picker mutation and the same fixed disk credits.

**Why.** [Short v2 tails](../evidence/receive-pressure.md) invalidate estimates
of writes per buffer. One connection can expose many short messages.
Increasing disk credits with peer count would spend more memory without
fixing this. Disconnecting at the watermark would lose a usable peer.

**Closed by the maintainer.** Keep the measured duplicate replies and
libtorrent unchanged. The [same-build comparison](../evidence/session-connections.md)
found 21.77% excess at 100 connections during download alone. Endgame
requests raced across peers. The diagnostic cancellation order still left
7.66% in committed or already transmitted blocks. Do not ship that change. The previous memory and speed
selection rule is superseded. Mobile test builds use the same fallback.
Mobile defaults await physical devices.
