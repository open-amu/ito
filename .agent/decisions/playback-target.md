# The playback target stays at 10%

**Decision.** Playback p95 may be at most 10% above a bare driver that hashes the piece as well. The verdict uses
paired ratios and their interval. 16 KiB pieces are measured but not judged.

**Why.**
- The bare driver without hashing is not a fair reference: Ito must hash before delivery.
- A piece of 16 KiB hashes in about 6 µs, so any fixed cost dominates the ratio while the absolute difference stays
  below 0.1 ms, which no player notices.
- An interval that contains the threshold means undecided. Neither the threshold nor the number of pairs changes
  after the results are known.

**Open again when** the measured workload stops being representative, for example with cold caches or with
playback during a saturated download.

Numbers: [playback-latency](../evidence/playback-latency.md). Steps:
[measure-performance](../playbooks/measure-performance.md).

**While downloading.** Keep the [managed workload](../../docs/guides/profile-measurements.md) separate.
It holds the sender, file and profile fixed and changes only the reads. A download without a player
can supply the traffic and completion control but has no read latency. Replacing that control with a
bare player would hide the additional payload. Neither ratio can decide the hot playback target.
The [paired results](../evidence/managed-playback.md) leave a scheduling change to the maintainer.
