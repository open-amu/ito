# Full recheck after a restart

**Decision.** After every restart the new writer hashes all candidate pieces before anything counts as
present. With the same driver format the candidates are the saved pieces inside the choice. With another format
they are all pieces of the choice. A legacy task with newly supplied metainfo always checks the whole choice.
Retirement also requires a full scan, including when the successor takes a new choice before dispatch.

**Why.** Files can change while no process runs, and a killed writer may have lost cached writes. A checkpoint is
a hint about where to look, not evidence. A matching layout alone cannot identify the old content.
Rechecking only the saved pieces could miss the sole match. When every selected piece fails,
[the restart stays paused](../rules/behaviour.md#restart) to avoid overwriting unrelated data.

**Rejected.**
- Requiring the next writer to start the old picker just to change a paused selection. The
  authorized replacement can reserve its files before dispatch, then confirm priorities and
  hash the whole choice once. The prior claims survive either way.
- Trusting the saved bitmap, or libtorrent's `seed_mode`, which counts unverified pieces as present.
- Rechecking in segments while the rest is already usable. It exists only as an experiment under
  [probe/](../../native/ito-lt-sys/probe), because trusting results
  across processes would first need a change of [behaviour](../rules/behaviour.md#restart) and proof that
  the content did not change.

**Cost.** Restart time grows with the amount of data. Playback and uploads wait until the recheck is sealed.

**Open again when** restart time of large torrents is a real problem for users. Start with the change in
[behaviour](../rules/behaviour.md#restart).

Code: [checkpoint/recheck.rs](../../crates/ito-runtime/src/checkpoint/recheck.rs).
