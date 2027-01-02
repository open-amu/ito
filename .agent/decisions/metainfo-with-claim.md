# Keep metainfo with the file claim

**Decision.** Commit the original routing-free envelope with the managed create. Use complete
info-hashes for [replay and writer admission](../rules/behaviour.md#requests) and an independent
digest to detect damaged bytes on retrieval. Keep both after disposing of the envelope. [Application additions](host-task-id.md) also bind the canonical envelope because encoding can change the first title.

**Why.** A source ID, layout and file lengths can all agree when the piece hashes differ.
Even a host driving the low-level API must be able to recover and reject the wrong registration.
The original info dictionary defines the content. Optional piece layers may change independently.

**Rejected.**

- A side file owned by the host. A crash between writes could leave a durable claim without its
  restart input, and a database backup would miss the file.
- Using the whole envelope digest as the sole request key. Two intentional downloads of the same content need distinct application keys.
- Accepting a legacy layout as proof of identity. [Recheck the entire choice](full-recheck-after-restart.md)
  after a one-time supply.

**Open again when** backup growth or read contention justifies a separate store that can prove
atomic admission, recovery and release together with the claim.
