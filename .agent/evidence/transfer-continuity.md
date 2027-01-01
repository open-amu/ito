# Transfer continuity during task edits

2027-01-01 on macOS arm64, local changes based on `98a52e2b`. The
tests used the native driver with synthetic metainfo, no peer addresses,
no tracker addresses and no DHT bootstrap nodes.

## First failures

The [route tests](../../drivers/ito-libtorrent/src/backend/transfer/network/route/tests/continuity.rs)
first failed at `route.permits(&next)` in
`a_verified_writer_can_keep_its_roster_when_only_order_or_preference_changed`
and `no_lost_or_inhibited_installation_can_carry_authority_across_an_edit`.
Both failures occurred after a successful physical readback. The
previous rule refused every change of control version. The tests for
retaining accepted offers and comparing endpoints also failed to build
before those checks existed.

## What the checks observed

The [publication barrier](../../crates/ito-ports/src/network/barrier.rs)
decides which range can reach the driver. The
[driver tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/preferences.rs)
supplied explicit sequences and control versions. They checked the
driver side independently of storage.

- A private writer with an active upload gate kept it through a queue
  change and a file preference change. The native picker reported
  ordinary priority then first priority. Repeating a
  [native configuration](../../native/ito-lt-sys/cpp/torrent/withdrawal.cpp)
  would revoke that gate even with an empty roster.
- Duplicate sends and a delayed inspection could not authorize the
  next sequence. The private site remained pinned. A delayed failure
  from the previous sequence could not authorize a different site.
  After an actual failure on the current sequence, switching sites
  withdrew the route and closed the upload gate.
- An invalid preference withdrew the previous route. A fresh closed
  preparation and activation restored service on the same writer.
- The pending IPv4 DHT subscription survived a queue edit. No IPv6
  subscription appeared. A profile policy change away and back to
  identical settings withdrew the grant and released the subscription.
  The [listener checks](../../drivers/ito-libtorrent/src/backend/discovery/service/tests/listener.rs)
  used a fake wire to verify port withdrawal and a failed join.
- The route tests rejected a missing or lost readback, an inhibited
  owner, stale control evidence, different physical limits, a different
  listener or proxy, and a partial grant. DHT and PEX remained
  unavailable until the matching readback.
- The [candidate tests](../../drivers/ito-libtorrent/src/backend/transfer/network/candidates/tests.rs)
  kept previously offered peers from being offered twice on the retained
  roster. A pending offer stayed eligible. A replacement roster could
  receive both addresses again, subject to the original source checks.

## Reproduction

The following filters passed 105 tests in 3.25 s. Clippy passed with
warnings denied for the native driver library and tests.

```sh
export CARGO_TARGET_DIR="$PWD/target/native/aarch64-apple-darwin/debug/plain"
export CARGO_BUILD_JOBS=4 ITO_LT_SANITIZER=""
cargo test --offline --locked --target aarch64-apple-darwin \
  -p ito-libtorrent --no-default-features --features native --lib -- \
  backend::transfer::network:: backend::transfer::selection::tests:: \
  backend::discovery::service::tests::listener
cargo clippy --offline --locked --target aarch64-apple-darwin \
  -p ito-libtorrent --no-default-features --features native --lib --tests -- -D warnings
```

These tests did not measure peer traffic, a live gateway or a remote
site. The private fixture opened the native upload gate directly.
The [managed gate check](../../crates/ito-profile/src/session/network/tests/start/uploads/managed/continuity.rs)
first lost active uploads on the first sharing observation after a
preference change. A restriction turn verified the new range but left the
picker on the previous control version. The following sharing turn closed
the gate and dropped every peer before the ordinary network turn.
On the same fully published installation the restriction turn now
revalidates the active picker under the edit reservation. New transfers
and discovery still wait for an ordinary turn. Tests on `94319db2` with
local changes passed 33 session network cases on macOS arm64. These
include a prior reduction and a stale observation. See the
[wire checks](task-transfer.md) for an independent sender measurement.
