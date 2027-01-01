# Keep system name resolution off the announcement path

**Decision.** A managed profile uses system DNS only on a direct route.
An explicit trusted cache replaces it completely. The independent tracker
client defaults to literals. A proxy forbids even reading the direct cache
regardless of configuration order.

The [endpoint](../../adapters/ito-tracker/src/endpoint.rs) validates the name.
Resolve it in lowercase with one terminal dot. Keep the original authority for
HTTP and TLS. Trackers ignore IPv6. Require one to sixteen IPv4 entries before deduplication,
all public. Empty, oversized, invalid, failed or late system answers mean local
unavailability. Keep the [private site](private-tracker-switch.md) on local failure.
Only an explicitly supplied cache can confirm the absence of IPv4 addresses.
For [DHT bootstrap](shared-discovery.md) validate both families independently
with a combined 16-answer bound. Keep one IPv6 representative after checking
every address. An IPv6-only success cannot suppress a later tracker retry.

Each set of startup options and its clones share two [lookup permits](../../crates/ito-profile/src/resolver/lookup.rs)
across opens. Independent options have separate budgets. No global pool or queue.
A worker holds its permit and absolute name until return, even after the 45-second
deadline invalidates its answer. A weak reference allows the profile to close.
Closing clears the [cache](../../crates/ito-profile/src/resolver.rs) and prevents late publication.

Each open caches up to eight sessions times two batches times 128 hostnames
plus sixteen [bootstrap contacts](shared-discovery.md). Bootstrap can hold
at most one of the two lookup permits. The other remains available to trackers.
Evict the least recently read entry. Retain successes for ten minutes. Deliver
failures once and let the scheduler time retries. Answers can survive a grant
change within one open. Recheck task, grant, route, withdrawal and address on
each attempt. A cached answer grants no permission to send.

**Why.** An OS lookup may outlive the profile. The cache lifetime covers a nominal
rotation through 256 slots. Treating pending lookups as site failures could delay
the retry past expiry. [Skip](../../crates/ito-runtime/src/network/discovery.rs)
only local contention before contact and preserve the prior minimum interval.

**Rejected.** Joining DNS workers could block shutdown. Returning a permit at
timeout could create another worker on every miss.

**Open again when** [IPv6](../../docs/plans/listening-and-ipv6.md) or a managed proxy
changes accepted families or routes. Preserve the [isolation and outage tests](../evidence/profile-defaults.md).
