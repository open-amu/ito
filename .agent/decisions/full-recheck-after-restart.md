# Full recheck after a restart

**Decision.** After a restart the new writer must recheck its first confirmed choice at any version.
Check every selected piece of a registered torrent, including an unchanged inherited choice.
Only a lower-level task without registered metainfo may limit the scan to saved pieces inside the
inherited choice when restarting from a checkpoint of the same driver format. A replacement
choice, format change or retirement always requires the whole current selection.

**Why.** Files can change while no process runs, and a killed writer may have lost cached writes.
Valid [writes since the last seal](../../tests/faults/profile/steps/completion.rs) would be
missed by a scan restricted to saved bits. A refusal consumes a version without verifying bytes.
The next choice can include pieces outside the saved bitmap. Only the new writer can establish
which pieces are present.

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

**Cost.** Playback and uploads wait until the new seal. [Batching](../evidence/engine-recheck.md)
cuts the cost of missing runs and avoids rewriting existing data. Every readable candidate
still requires a fresh hash.

**Open again when** independent evidence of unchanged bytes would justify relaxing
[restart verification](../rules/behaviour.md#restart).

Code: [checkpoint/recheck.rs](../../crates/ito-runtime/src/checkpoint/recheck.rs).
