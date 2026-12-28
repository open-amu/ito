# Full recheck after a restart

**Decision.** After a restart the new writer must recheck its first confirmed choice at any version.
It may limit the scan to saved pieces inside the choice only when restarting from a checkpoint
with the inherited choice, the same driver format and the original metainfo. A replacement after
refusal, a change of format, supplied legacy metainfo or retirement requires a scan of every
piece in the current choice.

**Why.** Files can change while no process runs, and a killed writer may have lost cached writes.
A refusal consumes a version without verifying bytes. The next choice can include pieces outside
the saved bitmap. Only the new writer can establish which pieces are present.

For legacy tasks a matching layout alone cannot identify the old content. Checking only saved pieces
could miss the sole match. If every selected piece fails after metainfo supply,
[the restart stays paused](../rules/behaviour.md#restart) to avoid overwriting unrelated data.

**Rejected.**
- Starting the old picker for each change while paused. Before first dispatch, each authorized
  replacement reserves its files and preserves earlier claims. The writer needs to confirm
  priorities and hash the final choice only once.
- Trusting the saved bitmap, or libtorrent's `seed_mode`, which counts unverified pieces as present.
- Rechecking in segments while the rest is already usable. It exists only as an experiment under
  [probe/](../../native/ito-lt-sys/probe), because trusting results
  across processes would first need a change of [behaviour](../rules/behaviour.md#restart) and proof that
  the content did not change.

**Cost.** Restart time grows with the amount of data. Playback and uploads wait until the recheck is sealed.

**Open again when** restart time of large torrents is a real problem for users. Start with the change in
[behaviour](../rules/behaviour.md#restart).

Code: [checkpoint/recheck.rs](../../crates/ito-runtime/src/checkpoint/recheck.rs).
