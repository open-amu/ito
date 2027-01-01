# No direct reads beside a writer

**Decision.** During a writer lifetime, playback bytes come from `read_piece_alert`. The bridge never reads a held piece on its own to
answer a player faster.

**Why.** This is the point where libtorrent
confirms that the piece is still held, and it keeps cancellation, slot accounting and draining in one place. A
second path would need its own answers for writes, clears, reselection, pause, lost alerts and upload faults.

## After retirement

[Playback](../rules/behaviour.md#playback) also admits an inherited, completed selection with
no writer. The decision covers the original scope, control version, claim and file. The shared
side of the writer lock excludes a new picker even between the physical and database checks.
There is no write or alert to order against. The same reader, window, deadline and last copy
check apply. Removed, frozen, unconfirmed replacement and incomplete selections cannot use it.

Keep one pinned group per task. Cap direct workers at eight independently of the eight writer
sessions to bound simultaneous opens. Cache one verified logical piece alongside the charged
proof table in the existing media budget. Use the same routing for sparse boundary bytes and
virtual padding as the writer. Check both digest families on a hybrid. Repeating a short read
can reuse the private verified copy, never unchecked bytes from disk.

Audit the whole group at the start of a window and again before lending it or invalidating
completion. Every physical read audits its own member. Repeating a group scan for each piece
would multiply the number of path checks by the number of selected files. Auditing only on a
cache miss would allow a second loan after a member was displaced.

Damage invalidates [recorded completion](recorded-completion.md) once. Retain the fact with the
retirement so rebuilding after event pruning accounts for the revision. A fresh writer must still
perform a full recheck. A paused task keeps its intent and waits for explicit resume.

Requiring a session here could block forever behind eight downloads. A seeding service would
also make ordinary playback depend on the user's sharing policy. A second unverified host reader
would have no whole-piece check or common delivery budget, so the old ordinal entry is removed.

## While a writer is live

**Scheduling.** A picker priority cannot preempt a full request queue. Install an
unflagged libtorrent deadline for each missing playback piece. It may cancel ordinary
requests and repeat a block already in flight. On cancellation or possession reset the
deadline and restore the piece's current [preferred or ordinary priority](task-management.md#transport-and-the-picker).
Once held, request exactly one read alert even on complete torrents.
See the [controlled resumption](../evidence/managed-profile-recovery.md#linux-arm64-resumption) for the wire observation.

**What was measured.** Most of the time of a 1 MiB read is hashing, which any path has to do. The gap to the bare
driver is within the target for 1 MiB and close to it for 4 MiB, see
[playback-latency](../evidence/playback-latency.md).

**Rejected.** A prototype that skipped the alert, and a list of ready pieces beside
[Reads](../../native/ito-lt-sys/cpp/torrent/reads.hpp).

**Open again when** that contract changes, or a measurement shows that queueing between worker and network
thread is the main cost. A readahead would then have to stay inside the same native slot and still finish with
the alert.
