# Batched writeback

**Decision.** On macOS the writer asks the system to start writeback (`F_FLUSH_DATA`) once at least
four writes, or three if all are at most 16 KiB, span 128 MiB or more. On Windows keep cached
writes and start one background flush per 8 MiB of positioned writes to a file. Keep the
[owner's flush and audit](#invariants-and-reconsideration) on both platforms.

## macOS

Thousands of scattered dirty regions slow the late part of a download. Starting writeback earlier
avoids that slowdown. The [Darwin request](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/kern_descrip.c#L3524-L3536)
uses `MNT_NOWAIT`. It grants no durability. A phase of scattered 16 KiB writes is about 20% slower.

- Smaller batches shortened the longest single call but slowed playback and increased CPU.
- Placing pieces in arrival order still left interleaved writes from different sources.
- Keep iOS unchanged without measurements there.

Revisit on slow external disks or when slow reads coincide with writeback under load.
Measure the start and end of each call first.

[Implementation](../../adapters/ito-fs/src/os/unix/transfer/writeback.rs) and
[measurements](../evidence/download-and-writeback.md), merged as `476c38e`.

## Windows

The [Windows implementation](../../adapters/ito-fs/src/os/windows/transfer.rs) uses
[`sync_all`](https://github.com/rust-lang/rust/blob/58cf8f9c35b355199727627d07ae34a4e2846d67/library/std/src/sys/fs/windows.rs#L400-L407).
Both Rust sync methods call [FlushFileBuffers](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers).
Neither bounds the time spent on a 128 MiB trigger.

- [Duplicating a handle](https://learn.microsoft.com/en-us/windows/win32/api/handleapi/nf-handleapi-duplicatehandle)
  retains the same [synchronous file object](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwcreatefile).
  An independent open separates that object but the [stream cache](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ns-wdm-_section_object_pointers)
  is shared. The [NTFS comparison](../evidence/windows-writeback.md) found write waits over 50 ms
  during helper flushes at 150 MiB/s in both rounds. The control also had writes lasting 50.03
  and 53.51 ms outside flushes. At 50 MiB/s the helper met every limit in both rounds.
- Synchronous batches on the owner moved a wait over 100 ms into a write. Both approaches
  missed the limits set before the experiment. This comparison only appended at EOF.
- With [shuffled sparse pieces](../evidence/windows-scattered.md), the helper shortened the
  checkpoints but all four at 150 MiB/s took over 50 ms. The allowance for slower control
  writes applied only to read and write waits. This ruled out the 128 MiB trigger.
- With sparse files and narrower audit rights, all four [running flushes](../evidence/windows-audit-open.md#playback-at-running-checkpoints)
  took 347–417 ms. Keep the cheaper audit. Granting data access for an unexplained side
  effect would couple checkpoint latency to the access mask of a temporary handle.
- The [smaller batch experiment](../evidence/windows-writeback-batches.md) kept the same
  layout and fixed limits. A 32 MiB trigger still allowed a 56 ms write wait. Only 8 MiB
  passed both high-rate runs and both low-rate confirmations. In that single-file trial
  8 MiB took more CPU per GiB than 32 MiB.
- In [four engine downloads](../evidence/windows-engine-writeback.md) this kept every
  running flush and overlapping extra read below 15 ms with the narrower audit.
  The 4 MiB piece trials had a lower median download rate. The paired range includes
  both gains and losses. Keep the trigger for playback latency.

## Invariants and reconsideration

An early request cannot replace a checkpoint, pause, release or close flush and ownership audit.
A failed request leaves the writer's outcome unknown. Windows documents
[delayed write loss](https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes--500-999-)
without promising a second report. Never rely on a retry to recover the first error.
Any helper must use independently verified pins, have at most one flush in flight and finish
before selection change or retirement.

The [Windows writer](../../adapters/ito-fs/src/write_handle/positioned.rs) counts successful
bytes separately for each payload and boundary. The next batch waits for any pending
[worker](../../adapters/ito-fs/src/write_handle/writeback.rs) reply. Reuse one open only
for the same volume and file identity while the original pins remain live. A failed
open after a write, a failed sync or a lost reply permanently fences this writer.
The owner opens a replacement with write data and metadata rights. Reading the body
is unnecessary and [expensive after new writes](../evidence/windows-writeback-open.md).
The paired cost including close supports keeping a single cached handle on this device.
The owner still visits every pin. Join before retiring or replacing the selection.
[Cancelling a staged copy](../../drivers/ito-libtorrent/src/disk/reselection.rs) before
the picker reset changes no pins. Restore the old routes without repeating a possibly
busy audit. This leaves the writer's failure latch intact across all files.

[Four large files](../evidence/windows-multifile-checkpoints.md) met the playback limits
while switching handles. The same test with 256 files below the threshold had no early
flushes and both running flushes exceeded 700 ms. Pooling the trigger would still leave
the [cost of visiting every file](../evidence/windows-multifile-checkpoints.md#cost-of-visiting-every-file),
estimated at 320 ms for 256 files even with no new data. The per-file threshold bounds
neither their combined dirty bytes nor owner latency. [Slower volumes](../../docs/plans/windows-port.md)
remain untested.
