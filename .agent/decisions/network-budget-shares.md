# Divide the network budget before activation

**Decision.** The managed profile divides connection and transfer limits by its session
capacity. [The policy](../../crates/ito-domain/src/network.rs) records that divisor as
part of its version. Each physical send keeps the same divisor for recovery. The original
low-level entry and earlier stores use one share. Closing resets the divisor to one.

**Why.** The first tracker task could reserve the entire profile ceiling. A second eligible
session then had to wait for withdrawal even when the host intended both to run. The
[aggregate check](../../adapters/ito-sqlite/src/network/session/budget.rs) remains necessary
when the budget allows fewer connections or bytes per second than there are sessions.

**Rejected.** Counting only active sessions would silently change the physical grant as
other tasks entered or left. Rebalancing that way requires a new policy version and proof
of every withdrawal before a wider grant. Removing aggregate admission would let several
[individually valid activations](../../tests/contracts/network/budget.rs) overdraw a profile.

**Open again when** measured underuse justifies a rebalancing protocol with durable
reservations and recovery across partial withdrawals.
