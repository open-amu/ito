# Share the routing table and revoke each public lookup separately

**Decision.** One open profile shares one read-only [DHT service](../../drivers/ito-libtorrent/src/backend/discovery/service.rs)
per enabled address family. Managed discovery starts with IPv4. A public writer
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

**Open again when** managed announcements, a second address family or
more simultaneous topics change the ownership or withdrawal requirements.
