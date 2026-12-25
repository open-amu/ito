# Full recheck after a restart

**Decision.** After every restart the new writer hashes all candidate pieces before anything counts as
present. With the same driver format the candidates are the saved pieces inside the choice. With another format
they are all pieces of the choice.

**Why.** Files can change while no process runs, and a killed writer may have lost cached writes. A checkpoint is
a hint about where to look, not evidence.

**Rejected.**
- Trusting the saved bitmap, or libtorrent's `seed_mode`, which counts unverified pieces as present.
- Rechecking in segments while the rest is already usable. It exists only as an experiment under
  [probe/](../../native/ito-lt-sys/probe), because trusting results
  across processes would first need a change of [behaviour](../rules/behaviour.md#restart) and proof that
  the content did not change.

**Cost.** Restart time grows with the amount of data. Playback and uploads wait until the recheck is sealed.

**Open again when** restart time of large torrents is a real problem for users. Start with the change in
[behaviour](../rules/behaviour.md#restart).

Code: [checkpoint/recheck.rs](../../crates/ito-runtime/src/checkpoint/recheck.rs).
