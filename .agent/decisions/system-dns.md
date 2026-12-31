# Keep system name resolution off the announcement path

**Decision.** A managed profile starts with a direct-only resolver. An
explicit trusted cache replaces it completely. The independent tracker
client still starts with literal addresses. Neither order of binding a
proxy and a direct resolver permits even reading the direct cache.

The [endpoint](../../adapters/ito-tracker/src/endpoint.rs) first validates
the name. Resolve the lowercase name with exactly one terminal dot.
Preserve the original authority for HTTP and TLS. A result has one to
sixteen IPv4 entries before deduplication. Reject the entire set if one
entry is outside public scope. Ignore IPv6 for this IPv4 request.
An empty, oversized, invalid, failed or late system answer means local
unavailability. An explicitly supplied cache alone can attest an empty
set. Keep the [private site](private-tracker-switch.md) on a local failure.

**Lifetime.** Two [lookup permits](../../crates/ito-profile/src/resolver/lookup.rs)
belong to one set of startup options including its clones. Reusing those
options keeps the same budget across opens. Independent options have
independent budgets. There is no global mutable pool or queue. A system
call may outlive the entire profile. A worker retains a permit with the
absolute name and a weak reference for its reply. A 45 second deadline
invalidates a late answer without lending its slot to a second worker.

One [cache](../../crates/ito-profile/src/resolver.rs) per open holds at most
eight sessions times two batches times 128 hostnames, evicting the least
recently read entry. A ten-minute lifetime covers a full nominal rotation
of 256 slots. Deliver a negative result once and let the existing scheduler
own the retry delay. An old name can be reused under a new grant within
the same open. It gives no sending right. Check the task, grant, route,
withdrawal and address on the new attempt. Closing clears the cache and
prevents late publication. No thread keeps a profile alive.

**Rejected.** Joining an OS resolver would block shutdown. Abandoning a
permit at timeout could create a worker on every miss. Counting pending
lookups as station failures can produce a retry interval longer than the
answer lifetime. Use [skip](../../crates/ito-runtime/src/network/discovery.rs)
only for local contention before contact, keeping the previous minimum.

**Revisit** when [IPv6](../../docs/plans/listening-and-ipv6.md) or a managed
proxy changes the accepted families or routes. Preserve the
[isolation and outage tests](../evidence/profile-defaults.md).
