# A listener change consumes a final closure

**Decision.** Separate what a tracked driver implements from the
endpoints permitted by its [current configuration](../../drivers/ito-libtorrent/src/backend/listener/slot.rs).
Registration builders stop working after dispatch. Keep one replaceable
input to the existing network planner. Publish a choice, including no
endpoint, only on the [writer's owner](../../drivers/ito-libtorrent/src/backend/transfer/network/replacement.rs).
The capability read takes a snapshot. Application takes another on
the owner. Neither holds the configuration mutex over an effect.

**Evidence for a change.** The caller waits for store confirmation.
Require a selected, running direct writer and the exact current action,
locally observed closed without a pending activation. Inspect again.
Outstanding cleanup, loss of the live session, pending control or a
shutdown fence blocks publication. A control change retires the option to replace the
endpoint, preserving the observed closure for other writers. An identical retry may succeed while it is still current.
A different choice needs a newer decision. Replacement grants no
transport and survives neither retirement nor restart.

**Why.** A closed overlap may already owe an activation for the old
interface. Inhibition alone does not prove that the old sockets and
mappings have gone. Rebuilding a writer loses its verified pieces and
requires another writer exit proof. A second policy or an endpoint
stored in a durable action would let old local addresses survive a
network change.

**Socket lifetime.** Apply the [Asio projection](../../tools/native/asio_source.py)
to every consumer. Linux and Android set close-on-exec in both creation
and accept. Darwin can only mark the descriptor before returning it
to Asio. This does not cover a simultaneous fork before the flag is set,
a fork without exec or a host explicitly passing the descriptor on.
Keep the Windows handle guard. Check [physical reuse](../evidence/listener-replacement.md).

**Revisit** if the owner stops serializing grants with control, or a
new platform changes socket inheritance or route teardown.
