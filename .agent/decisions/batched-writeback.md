# Batched writeback

**Decision.** On macOS the writer asks the system to start writeback (`F_FLUSH_DATA`) once at least
four writes, or three if all are at most 16 KiB, span 128 MiB or more. On Windows retain cached
writes and explicit owner flushes for now. Whether to start writeback earlier is
[open again](#invariants-and-reconsideration).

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
  writes applied only to read and write waits. The isolated experiment did not qualify the helper.

## Invariants and reconsideration

An early request cannot replace a checkpoint, pause, release or close flush and ownership audit.
A failed request leaves the writer's outcome unknown. Windows documents
[delayed write loss](https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes--500-999-)
without promising a second report. Never rely on a retry to recover the first error.
Any helper must use independently verified pins, have at most one flush in flight and finish
before selection change or retirement.

Reopen the Windows helper decision. With sparse files and narrower audit rights, all
four [running checkpoint flushes](../evidence/windows-audit-open.md#playback-at-running-checkpoints)
took 347–417 ms. Playback reads triggered during those flushes waited 351–423 ms.
Keep the narrower audit. The isolated helper still missed the original 50 ms limit at
150 MiB/s. Keep owner flushes while reconsidering how to start writeback earlier.
Measure both rates and verify the result during real playback before adopting a helper.
