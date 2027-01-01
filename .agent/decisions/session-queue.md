# Queueing download sessions

## Decision

The [coordinator](../map/scheduler.md) owns one transient turn per waiting task or
surviving delay. Rank ordinary ready waiters by [persisted queue position](task-management.md#placement).
Recheck that order before admission. Break ties by first observation of the
current intent, then by task ID.
Recover outstanding registrations before new work. A slot already won for playback
goes to that demand on the next scan if still eligible. Give fresh playback and
repair precedence over ordinary downloads. Cooling downloads and probes for known
file problems take only free slots. A failed probe goes to the tail.

Keep each offer with its writer. Match one waiter per claim and hold it through
join. Use idle writers first, then stalled ones. Only playback can interrupt a
progressing download, starting with the fewest verified bytes among eligible writers.
The [plan](../../docs/plans/sessions-and-seeding/queueing.md) gives the intervals.

## Why

Eight interrupted writers can each owe a close. Losing one place during contention
for metainfo left a binding outside shutdown. Even a proven exit needs a reservation.
A single missed page or a cancelled reader must never authorize an extra retirement.
Use the existing per-session received payload and verified progress since recheck.
The first protects a slow partial piece, the second covers local submissions.
Repeated observations give no extension. Physical retransmissions can delay a yield.

## Rejected

Persisting a timer would require trusting elapsed time across restarts. Assigning
priority by task ID alone strands later work. Pausing a displaced writer overwrites
intent. Admitting a ninth download writer evades memory and custody limits. Checking only
the file claim lets a replaced choice displace work for an excluded file.

## Open again when

Measure recheck cost, waiting time and useful progress on slow sources before
tuning the delays.
