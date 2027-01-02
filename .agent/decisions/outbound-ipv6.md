# Separate direct IPv6 from permission to listen

**Decision.** A [direct TCP grant](../../crates/ito-domain/src/network/constraints.rs)
may add IPv6 peers to the default IPv4 path. Keep the address family in the
[native roster](../../native/ito-lt-sys/cpp/torrent/tracker/roster.hpp).
With a listener use its exact families. Without one let the OS select
the source. A pre-registered single-family interface cannot turn into
a dual-stack grant. Keep the proxy IPv4-only. No family bit by itself
can publish an identity, authorize a candidate or reserve another slot.

**Why.** A mobile host may have no reachable IPv4 peer. An HTTP tracker
contacted via IPv4 can return IPv6 candidates. The tracker connection,
the peer connection and a port advertised to others are separate facts.
Keep [tracker DNS](system-dns.md) and UDP tracker replies limited to IPv4 until
the tracker transport itself can verify more.

An older database can contain an issued denial for the same request.
[Decode](../../adapters/ito-sqlite/src/network/session/read.rs) the complete
target and denial vector, require a consistent order across bindings,
and check the old rates and overlap. Only inspect and fence a changed
decision. Require a fresh preparation before expanding. No schema change.

**Rejected.** Recomputing old sends with today's rule could authorize
an expansion on a duplicate readback. Inferring support from the number
of connected peers fails on an idle route.

**Open again when** a proxy, tracker transport or new listener type
changes these constraints. Keep the [wire and recovery tests](../evidence/outbound-ipv6.md).
