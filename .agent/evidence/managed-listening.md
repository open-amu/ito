# Managed listener, port collisions and recovery

2026-12-31, base `d6df80be`. Rust 1.99.1. [Decision](../decisions/managed-listening.md).

- The first managed confirmation returned UnsupportedNetwork(6).
  Missing selection and allocation produced E0432 and eight E0599
  diagnostics. The public host expected mask 8689, now 8695. Check
  [every capability](../../crates/ito-profile/tests/host.rs) separately.
- Mac arm64 debug passed 51 profile, network and status cases. Cover
  the [default and explicit bounds](../../crates/ito-profile/src/shared/ports/tests.rs),
  stale joins, [4,096 rows](../../crates/ito-profile/src/session/network/endpoint/tests.rs),
  ambiguous ownership, mixed defaults, shutdown and obsolete delivery.
  Pure listening originally reported Waiting(0ns) for discovery. It
  must report Off when no discovery source is enabled.
- Linux arm64 debug, isolated loopback, Btrfs. The first occupied port
  returned Native while detaching it. The queued bind failure had
  reached a later pause query. A first repair also consumed an older
  same-address notice. The [native contract](../../native/ito-lt-sys/tests/native/transport/bind_failures.hpp)
  now distinguishes attempts, operation, family, port, error, duplicate
  and late notifications. It passed in 0.57 s. Direct TCP then still
  faced 29.99 s of cooldown. With a [separate listener restriction](../../drivers/ito-libtorrent/src/backend/transfer/network/cooldown.rs)
  the [same writer](../../tests/contracts/libtorrent_peer/wan/inbound/pending.rs)
  reopened TCP in the original test while listener retry remained blocked.
- The [public contract](../../tests/contracts/libtorrent_peer/wan/managed/listening.rs)
  passed TCP, uTP and occupied-port outbound transfer together in 4.20 s.
  Compare advertised and actual ports. Hiding an obsolete port can
  precede close (observed EADDRINUSE). Check the closing policy on the
  running writer and physically rebind both sockets. The [private HTTPS
  case](../../tools/native/wan_tls.py) checked the exact announced port,
  entry by an inbound peer and silence at the secondary station.
- In [three opens](../../tests/contracts/libtorrent_peer/wan/managed/listening/slots.rs)
  the eight slots used the same block with no inherited authority.
  A busy middle port left seven working. Check the entire list,
  TCP and UDP occupancy and release after each close. 6.00 s overall.

No public inbound claim, active read-only seeding, physical mobile handoff
or multi-adapter Windows observation. Those require separate evidence.

## With upload accounting

Replayed the unpublished changes on `4f63b911`. The references above use
the new commit IDs. On Apple arm64, the 65-row [subscription test](../../crates/ito-profile/src/subscription/tests/replay.rs)
measured 624 bytes per inline view, 248 per status, 6,721 inline views
within the full-list budget before dynamic charges, 678,912 bytes for
16 delayed lists. With a pending tracker, the [withdrawal test](../../crates/ito-profile/src/session/network/tests/start/uploads/managed.rs)
first delivered active uploads after network closure. Keep the network
version until delivery, even before source authentication. Single, full and
changed views now agree and preserve totals. The [discovery probe](../../native/ito-lt-sys/probe/discovery/check.py)
also needs the current build directory to check projected socket headers.
The independent flag check first failed with a missing argument. Six Python
cases include a mismatched include directory on the final variant.
