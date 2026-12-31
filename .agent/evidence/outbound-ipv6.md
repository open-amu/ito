# Direct IPv6 and the old listener requirement

Base `82b3babd` on the network branch. The [planner](../../crates/ito-engine/src/network/tests/tracker.rs)
returned None for a direct dual-stack grant. The managed host rejected
bit 8192. An isolated IPv4 tracker led to physical mask 17 instead of
8209. A bare TCP route read back 1 instead of 8193. The native contract
rejected IPv6 without a port. The evidence collector did not recognize
the new link marker.

## Family and source

On Linux arm64 debug the [isolated peer](../../tests/contracts/libtorrent_peer/wan/tracker_ipv6/outbound.rs)
held the first handshake. The only connection used IPv6 and HTTP as its
source. The kernel showed no listener. With TCP and HTTP still enabled,
removing IPv6 disconnected the peer and refused late offers under both
sequences. No payload escaped. The managed transfer in the same test
then verified the complete file. The first run of four registration
cases and four isolated WAN cases passed in 0.44 s and 8.22 s.

On macOS arm64 a [pause](../../native/ito-lt-sys/tests/native/transport/families.hpp)
left the bare family enabled and [readback](../../native/ito-lt-sys/src/ffi/torrent/tracker/tests.rs)
accepted an IPv6 connection credited solely to an IPv4 UDP source.
Both regressions passed after correction, as did the other three Rust
cases, the native transport contract and 13 evidence collector tests.

## Recovery

Changing eligibility alone made [old sends](../../adapters/ito-sqlite/src/network/session/tests/ipv6.rs)
and the [upgrade fixture](../../adapters/ito-sqlite/src/open/tests/upgrades/v13/network.rs)
fail to open. Checking one row at a time admitted a later denial after
a direct grant on another binding. Require one consistent ordering
across the original and latest actions. The former denial can still
be fenced after a reopen. A delayed reply cannot publish a new grant.

Final debug run on Linux arm64 included 18 isolated WAN cases (32.59 s),
17 tracker and restart contracts, five membership tests, 21 driver tests
and five old decision cases. The first combined run caught a stale
registration assertion. Check the exact capability mask 8305 and still
require an IPv4-only identity until IPv6 is requested. macOS arm64
also passed the [32,768 input masks](../../crates/ito-domain/src/network/tests/intersection.rs),
the previous rate limit case, managed membership, host capabilities and
the native build lints.

The WAN test used a controlled IPv4 station. It says nothing about a
host with no IPv4 route, a mobile handoff or public reachability.
