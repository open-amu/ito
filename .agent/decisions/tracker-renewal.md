# Tracker announcements after a route change

**Decision.** Within each writer binding, [schedule](../../crates/ito-runtime/src/scheduler/tracker.rs)
fixed batches by authenticated slot and [editable public trackers](task-management.md#discovery-and-disclosure)
by authenticated address key. A successful reply starts both clocks
even when cancellation or lost authority discards its peers. Bound routine updates
to 30 seconds through one day, then respect any longer explicit station minimum.
For a replacement route wait at least five seconds and respect the same minimum.
Measure both from the end of peer handoff with a monotonic clock.

| Prior observation | Next permitted action |
|---|---|
| No prior schedule | Start under a verified grant |
| In flight | Refuse concurrent use through the end of handoff |
| Failure | Keep backoff even on a replacement grant |
| Success on the same sequence, or existing connections | Defer early requests for fresh peers |
| Success, newer sequence, no connections, minimum pending | Report the remaining wait without contacting the site |
| Same replacement after the minimum | Request fresh peers once under current authority |

An early update requires the same history, protocol and privacy. Keep the
[private site](private-tracker-switch.md) pinned. A rejected slot or local delay
cannot grant a switch. A successful update sets both clocks for its own sequence.
Explicit minima can keep slots occupied beyond a day. The table remains bounded
at 2,048 slots and refuses new work if none can be evicted.

**Why.** Withdrawal clears the native roster. A pause, changed conditions or
even a limit change can leave a live writer waiting hours for another candidate.

**Candidate lifetime.** Keep up to the [session ceiling](session-connections.md) of distinct candidates of a
public torrent in memory across withdrawal. Check each again under the next grant,
then dial it in batches of at most 128 without contacting the site. Discard them for private torrents and when
proxy use changes, since dialing the same peers from both exits links them. Never store
an address on disk. Exclude local discovery and unknown privacy. The schedule above stays. This reverses an earlier rejection: [public runs](../evidence/managed-profile-space-and-routes.md#tracker-renewal)
left 13 to 16 minutes to wait although peers were known.

**Rejected.** Resetting the schedule loses completion history and permits rapid repeats.

**Open again when** a driver can keep a verified roster across a change in physical limits.
Keep [controlled-clock](../../tests/contracts/selection/discovery/reopen.rs) and
[managed transfer](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs) coverage.
