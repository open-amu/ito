# Private tracker switching

**Decision.** Keep the authenticated slot on the [writer](../../drivers/ito-libtorrent/src/backend/transfer/network/tracker/private.rs).
The scheduler serializes announcements through peer delivery. Only a failed site under the
current grant permits changing slots. Close the old route, clear candidates and verify zero
connections. Request a new grant before announcing again.

**Why.** [BEP 27](https://www.bittorrent.org/beps/bep_0027.html) requires one private tracker
at a time and disconnection of the old peers on a switch. A blocked endpoint, a rejected TLS
session, a redirect or an oversized reply can make this particular site unusable. The client
keeps every check and never follows a redirect. A local refusal, busy worker, locked key,
cancellation or stale grant cannot establish site failure.

**Rejected.** Round-robin scheduling contacts healthy sites unnecessarily. Keeping the slot
only in a worker or a bounded schedule loses the restriction on eviction. Discarding new
offers leaves old connections and queued candidates alive.

**Open again when** the driver can attest a complete change of peer ownership without
revoking the route. Preserve the [two-site socket test](../../tests/contracts/libtorrent_peer/wan/tls/switch.rs)
and the [managed path](../../tests/contracts/libtorrent_peer/wan/managed/private.rs).
