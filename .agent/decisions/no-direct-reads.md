# No direct reads for playback

**Decision.** Playback bytes come from `read_piece_alert`. The bridge never reads a held piece on its own to
answer a player faster.

**Why.** [Behaviour](../rules/behaviour.md#playback) requires the alert. It is also the point where libtorrent
confirms that the piece is still held, and it keeps cancellation, slot accounting and draining in one place. A
second path would need its own answers for writes, clears, reselection, pause, lost alerts and upload faults.

**Scheduling.** A picker priority cannot preempt a full request queue. Install an
unflagged libtorrent deadline for each missing playback piece. It may cancel ordinary
requests and repeat a block already in flight. Reset the deadline and restore the normal
priority on cancellation or possession. Request exactly one read alert through libtorrent
once held, including on complete torrents.
See the [controlled resumption](../evidence/managed-profile-recovery.md#linux-arm64-resumption) for the wire observation.

**What was measured.** Most of the time of a 1 MiB read is hashing, which any path has to do. The gap to the bare
driver is within the target for 1 MiB and close to it for 4 MiB, see
[playback-latency](../evidence/playback-latency.md).

**Rejected.** A prototype that skipped the alert, and a list of ready pieces beside
[Reads](../../native/ito-lt-sys/cpp/torrent/reads.hpp).

**Open again when** that contract changes, or a measurement shows that queueing between worker and network
thread is the main cost. A readahead would then have to stay inside the same native slot and still finish with
the alert.
