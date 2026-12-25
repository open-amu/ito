# Batched writeback on macOS

**Decision.** On macOS the writer asks the system to start writeback (`F_FLUSH_DATA`) once at least four writes,
or three if all are at most 16 KiB, span 128 MiB or more. Other systems are left alone.

**Why.** macOS slows down when one file has thousands of scattered dirty regions. BitTorrent creates exactly that
pattern. Starting writeback earlier avoids the slow phase.

**What it does not promise.** No durability. Checkpoint and shutdown still flush.

**Rejected.**
- Smaller batches: the longest single call got shorter, but playback under load got slower and CPU went up.
- Placing pieces in arrival order: the slow phase stayed, because pieces from several sources still interleave.
- Enabling it on iOS without a measurement there.

**Cost.** A phase of scattered 16 KiB writes is about 20% slower.

**Open again when** slow reads repeatedly coincide with writeback calls under a real load, or on slow external
disks. Record the start and end of each call first.

Code: [os/unix/transfer/writeback.rs](../../adapters/ito-fs/src/os/unix/transfer/writeback.rs). Numbers:
[download-and-writeback](../evidence/download-and-writeback.md). Merged as `476c38e`.
