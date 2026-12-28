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

**Destination failures.** The trusted cache can confirm an empty complete IPv4 set.
That answer makes the site unusable. A miss supplies no such evidence. For SOCKS5,
only a complete IPv4 CONNECT reply with host unreachable or connection refused
attributes the failure to the destination. A network outage, policy refusal or
partial response keeps the original site.

**Ambiguous failures.** A missing trust verifier, unavailable DNS cache, failed proxy
setup or known local network outage leaves the site pinned. This includes socket
creation and readiness polling. A connection refusal from the remote site is distinct. An isolated timeout may
also be local. Retry on the same slot after backoff. A second consecutive timeout for
the same writer, slot and network sequence permits a switch. A successful announce or
a different failure clears that observation. A prolonged silent outage can still look
like a dead site. Waiting indefinitely would also strand an unreachable private site.

**Rejected.** Round-robin scheduling contacts healthy sites unnecessarily. Keeping the slot
only in a worker or a bounded schedule loses the restriction on eviction. Discarding new
offers leaves old connections and queued candidates alive.

**Open again when** the driver can attest a complete change of peer ownership without
revoking the route. Preserve the [two-site socket test](../../tests/contracts/libtorrent_peer/wan/tls/switch.rs)
and the [managed path](../../tests/contracts/libtorrent_peer/wan/managed/private.rs).
