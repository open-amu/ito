# Keep one native place separate from download capacity

**Decision.** Use [one positive count](../../limits/bt_session_slots.inc)
for the managed writer limit, the registration list, announcement queue,
native download table and live control probe. Each profile must still
win a process-wide native place. Reserve one separate role for a shared
read-only seeding session. A competing profile must wait. This reservation
alone opens no session, changes no network grant and issues no exit proof.

Keep the same low bits for indexes across all roles. Check the decoded
index against the actual table before lookup. Advance the generation by
the number of roles until exhausted. Reuse only after join, even after
revocation. Handles are opaque and process-local.

See [capacity and replay checks](../evidence/session-slots.md).

**Why.** Increasing a common table to nine would admit another writer.
Sharing the registration list would displace a download and involve an
unrelated owner in exit certification. Reducing an index modulo a
one-place table would turn every invalid index into the current seed.

**Open again when** profiles can divide a process-wide descriptor,
memory and network budget explicitly. The [experiment](../../docs/plans/sessions-and-seeding/seeding.md)
decides whether the reserved place can safely be used.
