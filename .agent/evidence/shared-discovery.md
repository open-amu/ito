# Shared discovery and native retirement

2026-12-31. Starting at `4f63b911`. Wire checks used isolated Linux
arm64 on Btrfs. Timings below describe debug checks. They measure
neither public reachability nor sustained throughput.

## Native query lifetime

- At `356c6951`, four driver cases and the [native session check](../../native/ito-lt-sys/tests/native/session/discovery.hpp)
  passed after both rejected a carrier-grade NAT source. The [bind rule](../../native/ito-lt-sys/cpp/discovery/authority.hpp)
  accepts shared IPv4 only for local read-only discovery. Remote peers,
  bootstrap destinations and announcing workers keep the original filter.
- At `34af6896`, ABI 23 added [release](../../native/ito-lt-sys/include/ito_discovery.h).
  Initially the example could not compile and the linkage check accepted
  a missing release symbol. The [discovery check](../../tools/native/dht_check.py)
  uses the audited archive and checks the PEX boundary too. On macOS
  arm64 the session CTest and 24 tool tests passed.
- The [isolated example](../../native/ito-lt-sys/examples/discovery.rs) covered
  IPv4 and IPv6. Foreign and repeated releases returned `Stale`. The
  ninth live topic was refused. After one withdrawal the same socket
  admitted a ninth distinct topic. A 128-peer page passed and a 129-peer
  page retired the worker.
  [Native ownership](../../native/ito-lt-sys/cpp/discovery/session.hpp) bounds
  outstanding read-only traversals at 64, including cancelled work still
  awaiting cleanup. The [network turn](../../native/ito-lt-sys/cpp/discovery/operations.cpp)
  fences sending and drains old alerts before the same topic can return.
- A delayed reply could still add routing nodes after the peer callback
  expired. A top-level address vote reached the node before RPC matching.
  The [transaction tests](../../tools/native/test_dht_transactions.py) and
  [dispatch tests](../../tools/native/test_dht_source.py) first exposed 14
  failures and two errors in 25 tests, then three failures in 27 for votes.
  At `eb759960` and `b5bfbb4e` all 27 checks and seven checks against the
  pinned upstream source passed. No vendor edit was needed.
- The [projection](../../tools/native/dht_transactions.py) checks the remote endpoint
  and a 16-byte transaction ID for read-only queries and [client announcements](dht-announcements.md).
  Only node mode keeps two bytes. A 32-bit serial prevents reuse within a manager.
  The other 96 random bits reduce accidental reuse after reopening.
  Revoked observers abort on reply, timeout processing or a report of an
  unreachable endpoint without counting cancellation as node failure.
  The [wire test](../../native/ito-lt-sys/examples/discovery/node/revocation.rs)
  rejected old lengths, an altered suffix with a matching prefix, a late
  reply and duplicates. Invalid votes left the live node ID unchanged.
  A valid reply with a vote still delivered peers. This did not force an
  operating system to reuse a port or prove uniqueness across processes.

## Grants, peers and route changes

- With cloned registrations alone, the [shared transfer case](../../tests/contracts/libtorrent_peer/wan/discovery/shared.rs)
  saw eight sockets. At `fdad6c84` one IPv4 socket served eight different
  topics and then a ninth. Seven TCP requests completed with the router
  unavailable. During the ninth request the test withdrew UDP and selected
  an unavailable interface. Discovery reported failure under the same grant.
  All nine 256 KiB payloads matched. A stale peer saw no connection and
  the last withdrawal freed the port. Five isolated cases took 8.27 s.
- [Service tests](../../drivers/ito-libtorrent/src/backend/discovery/service/tests.rs)
  covered shared topics, a full table, slow readers keeping the newest
  eight pages, withdrawal during polling, a panicking transfer and two
  withdrawals racing replacement. An unconfirmed join once allowed a
  second stop to succeed and a sibling to confirm its permit. Both now
  retain failure. A page carries the generation of the turn that read it.
  The [candidate tests](../../drivers/ito-libtorrent/src/backend/transfer/network/candidates/tests.rs)
  caught the loss of a second origin for the same address. Withdrawing
  DHT retains other authorized sources in the 128-entry writer cache.
  The driver passed 28 cases on Linux arm64. The five wire cases passed
  again at `eb759960` and the vote check passed at `b5bfbb4e`.
- At `fe87be49` the [swarm readback](../../native/ito-lt-sys/src/ffi/torrent/swarm.rs)
  gained `pex_peers` for live outbound negotiations. Three Rust cases and
  the C++ target passed. The [PEX example](../../native/ito-lt-sys/examples/discovery/pex.rs)
  exercised repeated negotiation, disable, restore, disconnect and
  withdrawal. The [WAN contract](../../tests/contracts/libtorrent_peer/wan/pex.rs)
  including termination passed in 3.26 s.

## Managed integration on the branch

At `d202117b`, the [interrupted bootstrap](../../tests/faults/profile/network.rs)
and policy refusal both passed on Linux arm64 in 2.44 s. After killing
the process, each of two successive opens needed fresh confirmation.
Seven discovery and exit cases passed in 13.42 s.
Eight waiters tried two bootstrap names 16 times. One extra name evicted a
tracker and two blocked bootstrap calls occupied both lookup permits.
The [cache](../../crates/ito-profile/src/resolver.rs) holds a full tracker
rotation plus 16 contacts, 2,064 entries at eight sessions. Bootstrap can
use one of the two [workers](../../crates/ito-profile/src/resolver/lookup.rs).
Sixteen resolver checks passed twice with controlled answers. The
[bootstrap options](../../crates/ito-profile/src/options.rs) allow one
to sixteen contacts in place of the defaults.

Managed configuration originally rejected both capabilities. The isolated
[managed case](../../tests/contracts/libtorrent_peer/wan/discovery.rs) observed
private silence, four public pieces, principal revocation, offline playback
and twelve more pieces after fresh permission. Six [managed tests](../../crates/ito-profile/src/profile/network/tests/dht.rs)
covered equal confirmation, revocation and renewal, removal, delayed
bootstrap, shutdown and reopening. With authentication pending the first
[mixed check](../../crates/ito-profile/src/status/discovery/tests.rs)
got Failed(Dht) instead of Waiting. The 70 targeted macOS arm64 cases
passed including PEX at 2,999 and 3,000 ms and a delayed list. The
[build check](../../tools/native/test_build.py) initially missed the DHT
transaction generator. All 48 targeted tool tests passed after adding it.
No live system DNS measurement. The [managed registration](../../crates/ito-profile/src/session/registration.rs)
under test covered public v1 and hybrid identities. It did not establish
managed pure v2 or IPv6 discovery.

## Retiring candidates

At `d202117b` forgetting only Rust candidates left old retries in the
[native roster](../../native/ito-lt-sys/cpp/torrent/tracker/rotation.cpp).
Reoffering an address with both DHT and PEX lost the second origin.
Two symbol checks accepted a missing withdrawal. At `eb36fec1` two
native contracts, seven [candidate cases](../../drivers/ito-libtorrent/src/backend/transfer/network/candidates/tests.rs)
and four linkage tests passed on macOS arm64. Linux arm64 passed the
[PEX exercise](../../native/ito-lt-sys/examples/discovery/pex.rs)
and seven discovery and PEX WAN cases in 16.51 s. During a held block
request the same observed TCP connection survived loss of DHT.

## Pure v2

Against `eb36fec1` registration returned Invalid, a public writer lacked
HTTP support, the DHT grant got Unauthorized and the first request timed
out. The [pinned client](../../native/ito-lt-sys/tests/native/transport/topics.hpp)
produced a v2 topic, but the native tracked load failed. A v2 file tree
with an incomplete v1 layout also passed the native parser. The earlier
[WAN collector](../../tools/native/test_wan_evidence.py) rejected the
new evidence marker. Thirteen tool tests passed after the change.

The [wire test](../../tests/contracts/libtorrent_peer/wan/discovery/v2.rs)
used a separate profile per source and an independent 16-piece vector.
UDP tracker, HTTP tracker and DHT each gave the expected topic and the
first connection requested data after a matching handshake. Each of
the three readers returned the original 262,144 bytes. No DNS or public
tracker was contacted. This does not measure general swarm availability
or cover private TLS delivery of a v2 torrent.

On the change above `eb36fec1`, Linux arm64 debug passed 10 isolated
WAN tests in 23.80 s, 14 tracker and recovery contracts, five membership
cases and the driver selector. macOS arm64 passed both native contracts,
four Rust admission cases and clippy for the native build.
The full profile run then rejected local piece injection in 62 playback tests. Only the [offline fixture](../../crates/ito-profile/src/playback/tests.rs) selects an offline v2 driver.
[Normal registration](../../crates/ito-profile/src/session/network/tests/membership.rs) rejects that exact piece on both public and private tracked v2 writers.

## Process exit

An offline private writer reproduced the exit crash before DHT was enabled.
One ordinary return ended with signal 6. Six later children got SIGSEGV.
The diagnostic build showed a table destructor and a worker destroying
the same owner. At `e6989d44` the [three fixed tables](../../native/ito-lt-sys/cpp/session/process.hpp)
have process lifetime. Explicit closure still fences calls and joins each
worker. The [original pair of children](../../tests/contracts/libtorrent_peer/wan/managed/exit.rs)
and 32 alternating children exited with the expected return and panic codes
0 and 101, without a signal. This verifies exit status only. It gives no
clean shutdown evidence for an abandoned profile, disk loss or Windows.
