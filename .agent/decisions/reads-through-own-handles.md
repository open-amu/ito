# All driver I/O goes through verified handles

**Decision.** libtorrent runs with a custom disk interface. Every read and write goes to a file handle that Ito
opened from a pinned directory, checked and leased. The driver never opens a path. Verification of a piece reads
it back through the same handle.

**Why.** Paths can be replaced by links or other files between two calls. A pinned handle with a checked identity
cannot. It also lets Ito prove at release time that nobody still holds the files.

**Consequences.**
- libtorrent's default disk backends, resume data and file moves are not used.
- A pause must sync the original handles even when a name is gone. Treating the missing name as
  a failed native flush can destroy the session before it acknowledges the pause. Check names
  again when sealing and detaching. Only a verified stop or [unsealed retirement](../map/checkpoint-and-restart.md#retire-one-writer)
  can finish with [missing names](../map/files.md#missing-task-folder) or
  [changed paths](retire-changed-paths.md) in the base or payload group. Retire both
  together so losing one name cannot hide an alias on another.
- Each disk request needs a handover to the owner thread, up to 1 MiB at a time. Waking the owner directly
  (`8751f21`) cut first reads of 1 MiB and 4 MiB pieces to about a tenth and a fifteenth.
- Only blocks that this writer transferred count as covered. A sparse hole reads as zero and proves nothing.
- Count ordinary piece read errors with a successful pin audit against the same retry
  limit as checksum failures. A new writer can otherwise keep downloading a piece
  that the volume cannot read. A missing volume can return during the first audit.
  Probe the same range once between two successful audits and discard those bytes.
  Charge only a repeated failure. A failed worker must still close unsealed.
- A refused upload read cannot prove corruption. Revoke the grant before the
  empty reply so neither cached blocks nor a delayed reply can reuse it. Keep the
  same picker for recovery. A persistent read error or a checksum mismatch still
  requires a recheck before sharing.
- A paused recheck may wait on one native request while a path is unavailable.
  The worker still owns that request. A retry checks the same pins, clears
  a partial read or writes the identical bytes at the identical offset.
  An uncertain write must fail. Resubmitting the piece could duplicate a
  picker operation whose result is still unknown.

**Not open for discussion** as long as other processes may touch the download directory. File ownership
in [behaviour](../rules/behaviour.md#files) builds on it.

Code: [disk/disk.hpp](../../native/ito-lt-sys/cpp/disk/disk.hpp), [disk.rs](../../drivers/ito-libtorrent/src/disk.rs).
