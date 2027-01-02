# Dual-stack DHT and listener advertisements

2026-12-31. Base `1d614ef4`. Rust 1.99.1, uv Python 3.11, Linux arm64
in a fresh network namespace and macOS arm64. See the
[ownership decision](../decisions/shared-discovery.md).

## What failed first

- The [IPv6-only transfer](../../tests/contracts/libtorrent_peer/wan/discovery/ipv6_only.rs)
  rejected its numeric router as Invalid. So did the [dual-stack listener](../../tests/contracts/libtorrent_peer/wan/discovery/announcement.rs).
  The [contact parser](../../crates/ito-profile/src/resolver/bootstrap/tests/names.rs)
  rejected the valid bracketed literal. The WAN harness listed only plain
  and netem. The original evidence collector rejected the additional report.
- The [two-port regression](../../drivers/ito-libtorrent/src/backend/discovery/service/tests/listener.rs)
  could not supply a listener to the permit and lacked a port withdrawal.
  The [wire probe](../../native/ito-lt-sys/examples/discovery/node/revocation.rs)
  found no client role and no grant for a queued announcement.
  The [projection checks](../../tools/native/test_dht_source.py) first found
  no guarded node dispatch and no traversal credit on the final RPC.
- The [table replacement](../../drivers/ito-libtorrent/src/backend/discovery/service/tests.rs)
  tried to allocate 15 before shrinking the other family to one. Bound
  both the final contacts and the intermediate allocations to 16.
- An IPv6-only answer kept a subsequent tracker request unavailable
  instead of starting a new A lookup. An IPv6 literal without IPv6
  permission kept discovery waiting forever. A delayed inspection
  [kept the port verified](../../drivers/ito-libtorrent/src/backend/transfer/network/route/tests.rs)
  after a physical contradiction. The observation now fences both
  announcements without granting authority to the late query.

## Reproduction

- Run `./tools/check.sh network wan` on Linux. Its third namespace has
  only loopback, two simulated global IPv6 addresses and no IPv4 route
  even in the local table. Check `ipv6.json` for one exact test.
  `--unshaped` covers only the ordinary unshaped environment.
- The local container instead started with networking disabled and only
  loopback. Removed its automatic IPv4 address, installed the two /128
  fixtures and ran the same exact test unprivileged. The IPv4 forwarding
  and local tables were empty. The UDP bootstrap alone led to a TCP
  download without a tracker or listener. Passed in 2.30 s. No dependence
  on the public bootstrap servers was measured.
- In the ordinary isolated environment the DHT client sent an explicit
  IPv6 TCP port with the wire read-only bit. The TCP listener served the
  transfer path, the separate DHT socket supplied no implicit port and
  the IPv4 worker with a different local address made no announcement.
  Checked the complete payload and recovered the ports at shutdown.
- The standalone Linux UDP fixture verified all three roles on both
  families. It withdrew one of two ports for the same topic, granted it
  again and returned the obsolete token twice. Only the two current
  grants sent announcements. The independent lookup still delivered
  its own page. All 19 native CTests passed in 21.17 s. The permission
  table also covers eight topics, eight port grants, 64 traversals and
  the 30-second boundary.
- macOS debug passed 36 driver and 42 profile cases. The 65-row
  subscription test still charged 624 bytes per view. The Python
  checks covered 32 WAN and 59 source, flag and provenance cases.

No public inbound reachability, remote expiry time, gateway advertisement,
physical route changes or completed seeding are claimed.
