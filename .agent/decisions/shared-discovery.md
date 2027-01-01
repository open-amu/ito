# Share the routing table and revoke each public lookup separately

**Decision.** One open profile shares one outbound [DHT service](../../drivers/ito-libtorrent/src/backend/discovery/service.rs)
per enabled address family. Direct IPv6 requires no listener. A public writer
needs its own permit under the [network barrier](network-budget-shares.md).
The [readback](../../crates/ito-ports/src/network/readback.rs) confirms that permit.
Bootstrap health is a separate [observation](host-feedback.md). PEX uses live
connections. Both sources start off and stay unavailable to [private writers](private-tracker-switch.md).

An explicit [confirmation](../../crates/ito-profile/src/profile/network.rs) refreshes
the local route even for equal settings. Redistributing shares alone keeps it.
Use the [system resolver](system-dns.md) with at most one lookup in progress
for bootstrap. Sample the local address without sending a datagram. Check
the current policy and writer again before installing the result.

Transfer workers take turns driving the family. Hand off the owner before
calling native code and let withdrawals go ahead of new polls.
The last subscriber to a topic returns its [native grant](../../native/ito-lt-sys/src/discovery.rs)
on the network thread. The last subscriber to a family joins its UDP worker.
An uncertain release requires a full join. If that fails, further inspections
cannot confirm the permit. Only the [fenced closer](../../native/ito-lt-sys/cpp/session/slots.hpp)
may destroy a native owner, including during process exit.

**Why.** A lost interface can leave authorized TCP transfers healthy. A
replacement worker invalidates its DHT suggestions. Keep independently
verified origins in the [writer cache](../../drivers/ito-libtorrent/src/backend/transfer/network/candidates.rs).
On the next authorized pump or reoffer, withdraw stale retry rights
from the [native roster](../../native/ito-lt-sys/cpp/torrent/tracker/rotation.cpp)
as well. A live peer can finish transferring. Its last retry right cannot
outlive its source. Only the [current route](../../drivers/ito-libtorrent/src/backend/transfer/network/discovery.rs)
can admit an address. A fresh transaction suffix
separates successive workers probabilistically without a stable wire identity.

**Rejected.** A worker per transfer duplicated bootstrap traffic. A hash
alone let late responses reach a new subscription. Filtering only returned
peers still let old nodes and address votes change the shared table. A
process destructor could race a retiring writer and join the same owner twice.

## Dual-stack and explicit announcements

The system resolver can supply A and AAAA in one bounded call. Trackers
still use A. A custom IPv4 resolver remains authoritative. Applications
can also configure bracketed IPv6 literals. Share at most 16 selected
contacts between the two routing tables, shrinking before growing.
An active family does not stop the other from bootstrapping. Only a
subscribed, authorized family may make a probe.

The native bridge distinguishes a full node from a query-only socket and a client.
Both managed modes set the wire read-only bit and ignore incoming
requests. A private or shared IPv4 source can only query. On a global
address the client may also send an explicit port after the matching
transfer socket was verified on the same address. Never infer a port from
the DHT socket or advertise a different interface's address.

Use a separate [grant](../../native/ito-lt-sys/cpp/discovery/grants.hpp)
for each topic and advertised port. A lookup is the zero-port key. Each
key has a 30-second minimum interval. Keep eight topics, at most eight
port grants and 64 live traversals per family. A reply to the token
request cannot deliver peers. The final RPC holds the traversal charge
until retirement. Withdrawal on the network thread precedes listener
replacement. The same hash on another port can continue.

**Rejected.** A full node would answer unrelated requests. Releasing
only the lookup could allow a delayed token to announce a former port.
A second socket per transfer would duplicate routing and bootstrap.

**Open again when** advertisement behind a gateway, more simultaneous
topics or a seeding session changes the ownership requirements.
