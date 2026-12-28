# Record completion with the seal

The [task](../../crates/ito-domain/src/task/checkpoint.rs) retains what the last sealed bitmap
proved for its selection. Events carry the effective result at that revision. An inherited value
never authorizes reading, sharing or skipping a [restart check](full-recheck-after-restart.md).

## Why store a result of a calculation?

After [unsealed retirement](retire-changed-paths.md), the saved bitmap is a counter baseline.
It cannot tell whether the retiring writer still had that content. An interrupted recheck may
already have found a missing wanted piece without publishing a new bitmap. Neither fact can be
reconstructed from the old seal. Computing snapshots by decoding every layout and bitmap
(up to 128 KiB per task) would also hold the read transaction through thousands of old tasks.

Keep the local selection version with the result. A pending choice hides the previous seal.
Refusing it restores the previous result. Across a handoff, version one can name a different
choice, so changing the inherited selection explicitly discards its result. An unsealed exit,
an unsettled choice or contrary evidence during recheck also discards it. A scan interrupted
before any contrary evidence can still carry the old statement.

Revisit this decision if the handoff history alone can establish the same facts and bounded
snapshot reads can recover them without decoding the piece maps.
