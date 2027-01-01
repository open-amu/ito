# Divide the network budget before activation

**Decision.** Count live registrations that need peers and support a requested
peer route. An explicit transport-only policy funds bare TCP in registration
order up to the committed divisor. Give a returning uploader a chance to request a route from its
current sharing assessment. Cap the divisor by the smallest positive limit.
Batch membership changes for one network review interval from the first change.
Explicit host policy never waits for a batch. Persist the divisor in the same
[policy](../../crates/ito-domain/src/network.rs) and action records as before.

The full barrier must confirm every reduction before activation can expand a
route. Withdraw completely when preparing a peer route would leave a bare
transport outside aggregate accounting. The [aggregate check](../../adapters/ito-sqlite/src/network/session/budget.rs)
still arbitrates indivisible grants. New opens require host confirmation and
new membership. Unproven old writers remain in the durable barrier.

**Why.** A fixed divisor of eight left a lone writer at
[0.98 MiB/s under an 8 MiB/s limit](../evidence/network-shares.md).
Changing only the divisor reuses the existing restart and inspection protocol.
[Process capacity](session-connections.md) may reduce the finite connection total, even to zero. A zero allocation closes the route. Omit a payload rate to leave just
that direction unlimited. A finite task ceiling still applies, including
the native limit on representable finite rates. A numeric maximum would
silently change existing finite grants. Explicit zero remains invalid.

Keep absence distinct at each boundary. In SQLite the dedicated rate tag
sorts above positive signed limits. NULL belongs to a closed route.
[Migration 055](../../adapters/ito-sqlite/migrations/055_optional_rates.sql)
keeps existing values unchanged. Validate old histories before admitting
the tag. The ABI has its own explicit tag. Only the native bridge converts
it to the library's zero, after validating the entire tuple. Check both
the setting and the bandwidth class. Revoke outstanding startup credit
only for a direction that actually received it.

**Rejected.** Recomputing the share at send time would let a delayed reply
confirm a different allocation. Counting only connected peers would starve
discovery. Reading or decrypting endpoints to predict demand would put source
access on the control path. A tracker-capable registration can wait for peers
with its share even without a usable endpoint. Remainders stay unassigned.

**Open again when** an additional session type needs weighted shares or a
measured workload shows that waiting registrations block useful transfers.
