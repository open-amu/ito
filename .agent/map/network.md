# Network policy and sessions

## Entry

- Domain: [network.rs](../../crates/ito-domain/src/network.rs), [network/effective.rs](../../crates/ito-domain/src/network/effective.rs), [address.rs](../../crates/ito-domain/src/address.rs)
- Port: [network.rs](../../crates/ito-ports/src/network.rs) and its children
- Runtime: [network.rs](../../crates/ito-runtime/src/network.rs) (`policy`, `configure`, `configure_shared`, `assess`), [network/target.rs](../../crates/ito-runtime/src/network/target.rs) (`prepare`), [network/session.rs](../../crates/ito-runtime/src/network/session.rs) (`drive`)
- Planning: [network/session.rs](../../crates/ito-engine/src/network/session.rs)
- Storage: [network/session.rs](../../adapters/ito-sqlite/src/network/session.rs), widening in [network/session/frontier.rs](../../adapters/ito-sqlite/src/network/session/frontier.rs)
- Driver: [backend/transfer/network.rs](../../drivers/ito-libtorrent/src/backend/transfer/network.rs), listeners in [backend/listener.rs](../../drivers/ito-libtorrent/src/backend/listener.rs)

[Route review](../../crates/ito-profile/src/session/network/review.rs) distinguishes open, waiting
and restricted routes. A selection or control hold waits. For a closed writer use the
opening permission sampled by `NetworkTarget` and the host policy. Only an open route
can report active discovery. Explicit transport alone supplies no peers. A quota refusal remains visible but needs another activation.

## Managed confirmation

[Build information](../../crates/ito-profile/src/info.rs) and configuration share
one capability set. Reject the entire unsupported set before reserving the edit.
Read saved totals through `Network::policy` even before publication. Only explicit
confirmation initializes the current cache. [Announcements](../../crates/ito-profile/src/announce/status.rs)
report authenticated protocols separately from live failures. Re-evaluate with
that source ceiling only for display. Suppress prior assessments on a change of
network version or control version and hide unauthenticated source reports. See [host feedback](../decisions/host-feedback.md).

[`ManagedProfile::configure_network`](../../crates/ito-profile/src/profile/network.rs) checks the
process lock before taking `Shared.configuration`. Recheck admission
after waiting. Keep the mutex from the policy read through commit, reconciliation and
publication. Two simultaneous confirmations could otherwise plan against the same version
or publish a superseded relaxation after a restriction. Take `Shared.network` only to
replace the cached snapshot. [Sessions](../../crates/ito-profile/src/session/network.rs)
can still read the cache during the transaction and must validate the version before use.

[NetworkShares](../../crates/ito-profile/src/shared/shares.rs) tracks up to eight
bindings under the same mutex. [Workers](../../crates/ito-profile/src/session/network/budget.rs)
report demand before confirmation or a live review. Remove it on confirmed
closure or after the [original registration](../../crates/ito-profile/src/session/registration.rs)
joins and retires. A different epoch or a skipped restart proves nothing.
[The coordinator](../../crates/ito-profile/src/coordinator.rs) wakes at the
batch deadline. It can only redistribute a freshly confirmed policy.
The [planner](../../crates/ito-engine/src/network.rs) counts compatible peer
routes. [Preparation](../../crates/ito-ports/src/network/barrier.rs) discards
bare transport before peer activation. Explicit transport alone has no
peer reservation. Keep installed grants within the funded prefix.

[Outbound IPv6](../decisions/outbound-ipv6.md) has a separate bit in
the native roster. The [tracker planner](../../crates/ito-engine/src/network/tracker.rs)
checks the observed families before disclosure. Inspect and fence old
listener-only [decisions](../../adapters/ito-sqlite/src/network/session/read.rs)
under their original limits. See [isolated checks](../evidence/outbound-ipv6.md).

## Local interfaces

[System observation](../decisions/interface-observation.md) reads assignments
from [Unix](../../adapters/ito-network-sys/src/unix.rs) or [Windows](../../adapters/ito-network-sys/src/windows.rs).
The latter checks interface identity on default routes as well.
[Linux](../../adapters/ito-network-sys/src/linux.rs) and
[Darwin](../../adapters/ito-network-sys/src/darwin.rs) use separate route tables.
See [limits and platform checks](../evidence/interface-observation.md).

## Changing the listening address

Keep the [registered capabilities](../../drivers/ito-libtorrent/src/backend/transfer/network/ingress.rs)
stable. Intersect them with the endpoint's route ceiling. Pass a confirmed
final closure to [replace_listener](../../drivers/ito-libtorrent/src/backend/transfer/network/replacement.rs).
A new endpoint still requires a fresh grant. See the [decision](../decisions/listener-replacement.md)
and [old port and retained piece checks](../evidence/listener-replacement.md).

[Managed selection](../../crates/ito-profile/src/session/network/endpoint.rs) consumes
one survey. [Change](../../crates/ito-profile/src/session/network/listening.rs)
after closure, [start](../../crates/ito-profile/src/session/network/activation.rs)
after another verified grant. See [port ownership](../decisions/managed-listening.md)
and [isolated checks](../evidence/managed-listening.md).
[Mapping fallback](../evidence/managed-mapping.md) keeps the same writer and local port after verified closure.

## Windows listeners

The [native check](../../native/ito-lt-sys/cpp/torrent/tracker/listener/adapters.hpp)
requires all granted addresses on one active adapter at installation and readback.
[Bound](../../drivers/ito-libtorrent/src/backend/listener/bound.rs) passes the same
index to [local discovery](../../drivers/ito-libtorrent/src/backend/local.rs).
The [receiver](../../native/ito-lt-sys/src/multicast_windows.rs) checks the address
again before joining and at every verification. An ownership failure retires
the grant. A rejected [datagram](../../native/ito-lt-sys/src/multicast_windows/packet.rs)
spends one receive slot. Only an empty socket ends the round early without error.

## Owns

One versioned policy per profile, closed by default. The effective capabilities of an
execution are the intersection of host policy, conditions, source privacy, build and
registration. A change reaches each writer as an absolute setting, in two stages: a
preparation with the safe overlap, then an activation after every participant confirmed.

## Must not break

- A stored policy, a sent action and a visible scope are three facts. Only a physical readback confirms one.
- A send right exists once per sequence. After that, inspect only.
- Restrictions apply at once. Widening waits for every participating binding.
- [Task limits](task-management.md) intersect the versioned [share](../decisions/network-budget-shares.md) for both send slots at the action's control version.
  [Activation](../../adapters/ito-sqlite/src/network/session/budget.rs) still checks aggregate grants.
  [Route reuse](../../drivers/ito-libtorrent/src/backend/transfer/network/route.rs) requires continuous authority and unchanged effective settings.
- Switching between direct and proxy routing passes through a fully closed network.
- Private torrents use one [site tracker](sources-and-trackers.md) at a time. A switch
  fences the previous action and requires a fresh route. No DHT, PEX or local discovery.
- One address registry classifies destinations for every path, and it is checked again on use. A candidate is never permission to connect.
- `NetworkHold` is advice for the next sample, never durable authority.
- Limits live in [`limits/`](../../limits): 16 connections per session and 1,431,655,764 bytes per second, two thirds of what libtorrent can represent. Rust and C++ include the same files.
- [Receive pressure](../decisions/session-connections.md) is independent of the connection grant.
  Projected peers check the managed disk before reading and between messages. Keep the
  unread bytes on the same peer until its [queue drains](../evidence/receive-pressure.md).
  Changing the ceiling also requires checking persisted activation history.

## Not open

Guessing a gateway for port mapping, UPnP, WebSeed payload, public bootstrap from a bare
magnet, forced peer encryption on the public network, and anonymous mode stay closed. The
per-platform state is in [platforms](../evidence/platforms.md).

## Tests

- [Concurrent confirmations](../../crates/ito-profile/src/profile/network/tests.rs) hold back
  publication after the first commit and compare the final cache with the stored policy.
- [Membership](../../crates/ito-profile/src/session/network/tests/membership.rs),
  [upload restart](../../crates/ito-profile/src/session/network/tests/sharing.rs),
  [physical totals](../../tests/contracts/libtorrent/network/trackers/shares.rs),
  [kills](../../tests/faults/network/shares.rs) and [measurements](../evidence/network-shares.md)
- [network.rs](../../tests/contracts/network.rs) and `tests/contracts/network/`, [libtorrent/network.rs](../../tests/contracts/libtorrent/network.rs)
- [Competing allocations](../../tests/contracts/network/budget.rs) and
  [recovery during activation](../../tests/faults/network/inspection.rs)
- Isolated Linux network: [libtorrent_peer/wan.rs](../../tests/contracts/libtorrent_peer/wan.rs) through `./tools/check.sh network wan`
- [Managed profile](../../tests/contracts/libtorrent_peer/wan/managed.rs) checks network confirmation
  after reopen, continuation from verified pieces and cancellation of four silent announcements.
  Test autonomous completion, immediate playback and a seek over outstanding peer requests.
  [Reconnection](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs) replaces the
  peer after pause, a network switch and a limit change. At a long station minimum
  reuse a reachable public peer, wait for a lost peer and exclude private peers.
  Join the [peer](../../tests/contracts/libtorrent_peer/wan/peer.rs) before checking byte totals.
  Never request the verified prefix. Only concurrent playback may repeat a cancelled block.
  [Namespace counters and sockets](../../tests/contracts/libtorrent_peer/wan/managed/tracker.rs)
  observe connections independently of the engine. [Evidence collection](../../tools/native/wan_evidence.py)
  requires each managed test to report success in the current isolated run. On failure inspect
  `plain.json` → `resume_traces`. Each [trace](../../tests/contracts/libtorrent_peer/resume.rs)
  preserves requests, replies and cancels in peer order, including the event that broke the bound.
  The [controlled loopback peer](../../tests/contracts/libtorrent_peer/resume/controlled/peer.rs) delays replies
  to expose [successive cancellation rounds](../evidence/playback-cancels.md#one-read-can-exceed-64-frames).
- Crash: [network.rs](../../tests/faults/network.rs), [wan.rs](../../tests/faults/wan.rs)
- Windows: [synthetic assignments](../../native/ito-lt-sys/tests/native/transport/adapters.hpp),
  [shared group](../../drivers/ito-libtorrent/src/backend/local/sockets/windows.rs),
  [exclusive endpoints](../../native/ito-lt-sys/tests/native/transport/exclusive.hpp)
