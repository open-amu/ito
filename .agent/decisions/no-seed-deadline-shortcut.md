# No shortcut for read requests of complete torrents

**Decision.** Not merged. The branch stays local as an experiment.

**Idea.** For a torrent that is completely held, libtorrent reads a piece as soon as a deadline is set. Ito could
skip the synchronous question whether the piece is held, and three asynchronous calls that prepare the deadline.

**Result.** The synchronous wait really disappeared and all native contracts passed. The median of 16 KiB first
reads improved by about 5 µs, but p95 changed by about 1%, one group got slower, and the only valid 1 MiB pair was
slower too.

**Why not.** Two ways to submit a request cost permanent care in the riskiest part of the bridge. The gain does not
pay for that.

**Open again when** a quiet machine shows a consistent p95 gain over complete AB and BA groups. All three facts must
then hold together: `is_seeding`, not `seed_mode`, and every piece counted, because `seed_mode` counts unverified
pieces.
