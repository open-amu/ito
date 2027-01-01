# Network budgets

## Membership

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

## Payload rates

[`NetworkLimits`](../../crates/ito-domain/src/network/settings.rs) intersects
each direction separately. The [divisor](../../crates/ito-engine/src/network.rs)
uses connections and the present rates. The [store](../../adapters/ito-sqlite/src/network/record.rs)
encodes open rates separately from absent budgets. Check the aggregate
in [Rust](../../adapters/ito-sqlite/src/network/session/budget.rs) and SQL.
[Installation](../../drivers/ito-libtorrent/src/backend/transfer/network/install.rs)
and [readback](../../drivers/ito-libtorrent/src/backend/transfer/network/measurement.rs)
carry both directions across the same barrier.

## Verification

- [Membership](../../crates/ito-profile/src/session/network/tests/membership.rs),
  [upload restart](../../crates/ito-profile/src/session/network/tests/sharing.rs),
  [physical totals](../../tests/contracts/libtorrent/network/trackers/shares.rs),
  [kills](../../tests/faults/network/shares.rs) and [measurements](../evidence/network-shares.md)
- [Directional rates](../../crates/ito-profile/src/session/network/tests/membership/rates.rs) and
  [policy interruptions](../../adapters/ito-sqlite/src/network/tests/interruption.rs)
- [Physical recovery](../../tests/faults/network/physical.rs) keeps the native driver alive after the issuer dies.
