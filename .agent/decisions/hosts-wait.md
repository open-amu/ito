# Hosts wait instead of spinning

**Decision.** Hosts observe once, then wait on `TransferWaiter` for a hint or for at most 25 ms, then observe again.
The driver's owner thread serves disk requests without the host.

**Why.** Calling `pump` in a loop burned about 585 CPU seconds per GiB on a 10 Mbit/s line. Waiting costs about as
much as the bare driver.

**Rules.** A hint proves nothing: no piece, no permission, no finished action. A closed session invalidates its
waiter. At most one waiter per binding, one pending hint.

**Cost.** Playback under load gets slower at the tail (p95 3.7 instead of 1.7 ms). A host that is serving a player
may poll more often.

**Rejected.** Reusing the last readback for 1 ms, which only made the loop spin faster. Waiting on native alerts for
playback, which did not lower p95.

Code: [waiter.rs](../../drivers/ito-libtorrent/src/backend/transfer/waiter.rs). Numbers:
[host-cpu](../evidence/host-cpu.md). Merged as `b789e5b`.
