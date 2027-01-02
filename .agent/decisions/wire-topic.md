# Keep the first wire topic separate from the full content ID

**Decision.** Choose v1 for v1 and hybrid transfers. For pure v2 use
the first twenty bytes of the full v2 hash. Use this for the initial peer handshake, tracker requests,
DHT lookups and announcements, and local discovery in independent hosts. The [writer](../../crates/ito-profile/src/session/registration.rs)
still needs an exact match on every original hash, a verified privacy
classification and all required piece layers. A [private writer](private-tracker-switch.md)
can use only the selected site over HTTPS.

**Why.** [BEP 52](https://www.bittorrent.org/beps/bep_0052.html)
defines the truncated tracker and handshake fields. The pinned client
already selects this topic for a pure v2 connection. A hybrid can
upgrade during negotiation after its first v1 offer. Preserve that
behavior and check it against the [client's announcement order](../../native/ito-lt-sys/tests/native/transport/topics.hpp).
The [three isolated sources](../../tests/contracts/libtorrent_peer/wan/discovery/v2.rs)
check discovery separately from the actual first outgoing handshake.

**Rejected.** Using the preferred hash alone would change the initial
hybrid topic. Starting two announcement schedules would duplicate site
traffic and complicate minimum intervals. Matching a prefix at admission
would discard part of the stored identity.

**Open again when** an additional protocol needs a second simultaneous
topic or changes the first outgoing handshake.
