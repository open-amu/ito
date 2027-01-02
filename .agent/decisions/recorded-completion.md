# Record selection progress with the seal

The [task](../../crates/ito-domain/src/task/checkpoint.rs) retains what the last sealed bitmap
proved for its selection. [SelectionProgress](../../crates/ito-domain/src/selection/progress.rs)
binds completion to verified and wanted bytes. Paused and queued tasks may lack a live picker to
supply those counts. An event carries the effective result at its revision. An inherited value
never authorizes reading, sharing or skipping a [restart check](full-recheck-after-restart.md).

## Why store a result of a calculation?

After [unsealed retirement](retire-changed-paths.md), the saved bitmap is a counter baseline.
It cannot tell whether the retiring writer still had that content. An interrupted recheck may
already have found more missing bytes than the previous seal allows. Neither fact can be
reconstructed from the old seal. Computing snapshots by decoding every layout and bitmap
(up to 256 KiB per packed bitmap) would also hold the read transaction through thousands of old tasks.

Compute the three values once per observation from distinct logical pieces. Only a change
to a complete verdict calls for an immediate running seal. Ordinary byte deltas do not write
an event. Rates, peer counts and peer addresses cannot be reconstructed from a seal.

Keep the local selection version with the result. A pending replacement hides the local seal.
Refusing the replacement restores that seal. Retiring with the replacement still pending
discards the result because the successor will take the requested files.

An inherited default can await priority readback through several interrupted handoffs.
There is no change of files, so keep the result as long as the original seal and each
intervening default agree. Reusing version one alone cannot prove this. An explicit choice
in a successor, a refused default, an unsealed closure or contrary evidence during recheck
breaks inheritance. [Direct playback](no-direct-reads.md) also withdraws the inherited result
when a whole-piece check fails under shared custody. Its invalidation record accounts for the
revision after event pruning. Priority readback still belongs to each new writer.

Revisit this decision if the handoff history alone can establish the same facts and bounded
snapshot reads can recover them without decoding the piece maps.
