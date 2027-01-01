# Managed NAT-PMP

[Decision](../decisions/managed-listening.md) and
[managed contract](../../tests/contracts/libtorrent_peer/wan/managed/listening/mapping.rs).

## First failures

- A valid observed link selected a listener with `mapping_enabled() == false`.
  The host rejected bit 8. A listener could not report mapping state.
  Review also found a local alias that was ineligible as a source
  could pass as a gateway. The [endpoint cases](../../crates/ito-profile/src/session/network/endpoint/tests/mapping.rs)
  first received a mapped listener on that input. Exclude all local
  aliases regardless of source eligibility. All 15 selection tests passed.
- The first datagram changed state (12 bytes) instead of requesting an
  address (2 bytes). Two queued replies could disappear in one call.
  Missing turns and late success both left a probe pending at its deadline.
- The [owner tests](../../crates/ito-profile/src/session/network/tests/start/observation.rs)
  retained a refusal across an observed closed host policy.
  In the managed contract, the gateway received no new query after
  opt-out and reauthorization. Lowering only the bandwidth independently
  reproduced the missing query. Pending deletion had started a transport
  cooldown. Both reached the original socket read limit.

## Checks

A fresh disconnected Linux ARM64 namespace had only loopback, one
selected private address with a /24 and a nonstandard IPv4 default
next hop delivered to a local route. The gateway was not an interface
address. The test checked routes and local delivery before each case.
The [CI entry](../../tools/native/wan.py) requires the separate gateway
mode, one exact contract and a unique managed mapping marker.

- TCP and UDP both confirmed. The tracker received external TCP port
  48001 while status kept 24501. Shutdown waited for both deletions.
- TCP accepted, UDP denied. Both deletion replies preceded local
  fallback. The local tracker port and the entire downloaded file matched.
- Silent gateway. Three queries, no lease or deletion, at least 1750 ms
  before fallback. The same payload and socket checks passed.
- Opt out after denial, authorize again, then reduce download rate
  by half. A fresh exchange worked on each authorization. The reduced
  grant was read back. Shutdown still waited for both protocols.

All four cases passed together in 20.18 s in debug. The existing
[driver contracts](../../tests/contracts/libtorrent_peer/wan/gateway.rs)
and managed listening group also passed (9 tests, 12.19 s), including
kill and replacement, renewal without polling, lost acknowledgements and
retirement. The driver and isolated LAN group passed 48 tests. The
[probe tests](../../drivers/ito-libtorrent/src/backend/mapping/tests/probe.rs)
use supplied instants for the exact deadline, long stalls, duplicates,
cancellation and one-call I/O bounds.

No claim about a physical gateway, incoming Internet access, address
translation beyond the first router or persistence of a lease across
power loss. A killed owner can leave a remote lease. A new one must
establish its own evidence.
