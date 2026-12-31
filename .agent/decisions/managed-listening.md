# One stable port block and one revocable choice per writer

**Decision.** Listen and uTP require explicit host confirmation. The
[profile](../../crates/ito-profile/src/session/network/listening.rs)
samples eligible addresses on its existing network turn. Keep one
[port](../../crates/ito-profile/src/shared/ports.rs) per complete
session identity through restrictions, withdrawal and driver join.
Occupancy and queued demand are independent. Reserve the first port
for read-only seeding even while that feature is off. Derive the
whole block from the profile ID in 20000–32000 or validate the
host-supplied first port in 1024–65527. Order of assignment can change
on reopen. No disk field or new task identity.

**Selection.** Use the [survey](interface-observation.md) only for this
turn. Require up and uniquely owned eligible addresses. Prefer the
observed defaults. Reject multiple candidate interfaces or inconsistent
defaults. Without a default require just one eligible interface. For
each authorized family choose its lowest eligible address on that
interface. No wildcard, discovery of local peers or firewall change.

**Change.** Wait for the group to confirm a final closure under the
real policy, with opening authority withheld for this writer. Check the
task and current policy before [replacing](listener-replacement.md).
Reset the old announcement observation. Only another network grant
can bind. The native proof must match each endpoint and transport.
Publish the bound port under the matching intent and network versions.
An obsolete status disappears before withdrawal can finish.

**Refusal.** The owner fences and collects earlier alerts before
submitting a binding. A failed submission retains the writer only on
verified closure. Consume at most one matching local bind failure per
family in its rollback. A late error cannot use that exception.
A listener failure keeps its original 30-second cooldown. Removing
that configuration after closure lets permitted outbound TCP resume
during the delay. Outstanding cleanup and other failures still block.

**Rejected.** Ephemeral ports would change announcements across starts.
Deriving ports from budget shares would move active sockets when a
sibling pauses. A prior bind probe races the real bind. A second
watcher would duplicate the existing review and require a shutdown
protocol of its own. Revisit if one session can own several downloads,
or if OS route preferences become observable. See [measurements](../evidence/managed-listening.md).

## Optional NAT-PMP

Require Listen and PortMapping. Restrict the survey's IPv4 default to
one next hop on the selected link. Exclude conflicting owners, local
addresses, ambiguous prefixes and non-host endpoints. An unusable
gateway leaves a local listener. Never guess the first host, discover
peers, or import an external address from a router.

Before changing state, use the [NAT-PMP address request](https://www.rfc-editor.org/rfc/rfc6886#section-3.2)
on the authorized socket. The reply only permits starting an exchange.
A silent router cannot leave a lease from this query. A speculative
lease instead would incur a deletion obligation on every unsupported
router. Use the existing short exchange budget, three sends over
1.75 s. Reject even a queued success at the deadline. Limit each
`NatPmp::check` or `revoke` to one receive and one send.

Only publish the translated TCP port to the tracker after all requested
protocols have valid leases. The task reports its local port. A refusal
withdraws the transport. Require a positive deletion reply per attempted
lease, even if a request was denied. An unconfirmed cleanup inhibits the
binding. Ordinary pending deletion fences the attempt without a transport
cooldown. Another action must follow observed closure.

After verified closure, remember a failed mapping for the same endpoint
on that worker. Keep the local listener and any authorized outgoing path.
Clear the refusal on a different endpoint or observed opt-out. Budget
changes alone cannot force repeated retries. The driver's 30 s mapping
hold belongs only to the failed choice. A successful change retires that
hold, never an unrelated cooldown. No new durable state. See
[refusal, retry and cleanup](../evidence/managed-mapping.md).
