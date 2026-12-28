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
  can finish with [missing names](../map/files.md#missing-task-folder) in the base or
  payload group. Retire them together so losing one name cannot hide an alias on another.
  The original pins and gateway must still close.
- Each disk request needs a handover to the owner thread, up to 1 MiB at a time. Waking the owner directly
  (`8751f21`) cut first reads of 1 MiB and 4 MiB pieces to about a tenth and a fifteenth.
- Only blocks that this writer transferred count as covered. A sparse hole reads as zero and proves nothing.

**Not open for discussion** as long as other processes may touch the download directory. File ownership
in [behaviour](../rules/behaviour.md#files) builds on it.

Code: [disk/disk.hpp](../../native/ito-lt-sys/cpp/disk/disk.hpp), [disk.rs](../../drivers/ito-libtorrent/src/disk.rs).
