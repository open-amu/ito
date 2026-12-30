# Exit proof on Windows NTFS

2026-12-30 UTC. Windows 11 25H2 x64 build 26200.9974, local NTFS, Rust 1.99.1 MSVC.
The observer, owners and test children ran without elevation. See the
[decision and assumptions](../decisions/exit-needs-independent-proof.md) and
[reproduction steps](../../docs/platforms/windows.md#重新挂载检查).

## Process observation

Before implementation at `6ecfb65`, one ordinary observer requested
`PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE` without inheritance. The last error
was read only after failure. Each successful observation queried creation FILETIME and
polled that same process handle with a zero timeout.

| Target | OpenProcess | WaitForSingleObject |
|---|---|---|
| Unassigned nonzero PID | NULL, 87 | No handle |
| Same-user live child | Handle | 258 (timeout) |
| System process, PID 4 | NULL, 5 | No handle |
| Exited child, code 259, another process still holding a handle | Handle, unchanged creation time | 0 (signalled) |
| Same PID after the keeper exited | NULL, 87 | No handle |

[OpenProcess](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-openprocess)
also returns 87 for PID zero. The [observer](../../adapters/ito-process-sys/src/windows.rs)
rejects a zero PID or zero creation time before opening. It compares
[creation time](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getprocesstimes)
and uses the [wait result](https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitforsingleobject).
At `52fd8d0` all six [tests](../../adapters/ito-process-sys/src/windows/tests.rs) passed.
PID reuse used a live PID with a different recorded creation time. Missing query and wait
rights were exercised separately. Reuse by an inaccessible system process can permanently
block a task that has no first seal.

## Lock lifetime and inherited handles

At `6ecfb65` a child deliberately inherited its parent's lifetime file handle and verified
the same [file identity](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_info).
Before termination, both inherited and independent reads and an independent exclusive
lock failed with 33. In 30 of 30 trials the first independent lock attempt after the owner
signalled succeeded while the child still held its handle. After unlock the child could
read in all 30. This bounds the release time. It also shows why
[byte locking](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-lockfileex)
alone cannot test inheritance.

The [Ito test](../../tests/platform/windows/locks/inheritance.rs) at `f72a725` kept a
grandchild alive across its parent's forced death. All 11 protected files went from
sharing violation to exclusive access, including the database, WAL, shared memory,
both lock files and payload. The deliberately inherited control stayed busy until the
grandchild exited. The Windows file runner requires one named success.

## Writes after handoff

At `6ecfb65` the [probe preserved at aaf2d44](../../adapters/ito-volume-sys/tests/late-writes-windows.c)
used eight independent synchronous handles and disjoint 1 MiB ranges of one sparse file.
Build with x64 MSVC `/W4 /WX /O2 /MD /std:c17` and `advapi32.lib`, and run the executable
without arguments in a new empty private directory on NTFS. Both arms first verified contention.

- In 200 forced exits each writer completed two rounds and at least two were sampled
  inside their write intervals before [termination](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess).
  In all 200 the next owner acquired the lock while the process wait still returned timeout.
  Only after the process signalled did the observer take its first snapshot. It then flushed
  and compared through a fresh handle and repeated the check through the original reader.
  **0 of 200** changed.
- In 200 early releases the old owner stayed alive and wrote one range after the first
  snapshot. The observer detected exactly that change **200 of 200** times.

The comparisons cover the interval from the first snapshot through the last read.
They do not measure writes outside that window or persistence after power loss.

## Recovery and reattachment

With the [reopen tests](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen.rs)
on `6ecfb65`, a killed writer remained blocked and a live owner without its descriptor
allowed open. With the Windows candidate corresponding to `07557e6`, 24 SQLite process
lock entries passed, including one child entry. Cases included two reopens, all four
open and restore paths while live, cancellation, clean close, missing lock conflict,
replacement of either file, a partial overwrite and failed file and directory flushes.

The [ordinary supervisor](../../tools/windows/remount-owner.ps1) and
[temporary VHDX fixture](../../tools/windows/remount.ps1) were added at `ab09414`.
The fixture calls [CreateVirtualDisk](https://learn.microsoft.com/en-us/windows/win32/api/virtdisk/nf-virtdisk-createvirtualdisk)
and checks the physical path against the new disk and its partition before formatting.
It verifies the disk extent on the handle used for
[forced dismount](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_dismount_volume).
One local 256 MiB VHDX passed forced dismount, detach and reattachment on the same drive
letter and disk number. The administrator ran only the disk fixture. All Ito processes ran
as an ordinary user. The qualification binary used the Windows candidate before public
enablement. An unsealed writer held the original database, directory and payload open.

- All four attempts after reattachment failed, including direct payload I/O, a managed append,
  creation through the original directory handle and a transaction on the original connection.
- Both locks were independently available. The two open and two restore paths all returned
  `Busy` while the old owner lived. The lifetime record stayed byte-for-byte unchanged.
- After forced death the new host confirmed the original payload, absence of the new file
  and unchanged authorization version through a separate read-only SQLite connection. It
  retired the unsealed execution and verified the same task and claim on the second open.
  The administrator fixture detached and removed the verified image. Both sides completed.

## Automated checks

`00729ce` enabled the production check. The [release runner](../../tools/windows/contracts.py)
at `3309a55` requires 33 distinct successes, including six process observations, thirteen
SQLite cases and the child inheritance test. The ordinary-user run produced all 33.
The exact Windows in-use case failed with the switch closed. An unsupported temporary
volume also fails the Windows [fault suite](../../tests/src/crash.rs) instead of
silently omitting pre-seal recovery.

For the native host, a second handle could neither read the live record nor write a
replacement (33). Truncation succeeded before the failed write. The [lifecycle test](../../tests/contracts/libtorrent/profile/lifecycle.rs)
therefore changes the length and checks it. The [retry fixture](../../crates/ito-profile/src/profile/startup/tests/windows.rs)
provokes a failed release by briefly adding a second database name after database close.
The lock is free, the process is alive and the record must survive the retry unchanged.

## Repeated checks and shutdown

At `97b4125`, 500 ordinary lock checks took 348 ms and added 8,000 process handles.
In isolation, 500 calls to `CfGetSyncRootInfoByHandle` on local NTFS returned
`0x80070001` and added 500 handles, with or without a length output. At `9f61f52`,
[member checks](../../adapters/ito-sqlite/src/process_lock/file/windows.rs) through the
pinned directory took 47.7 ms for 500 calls and added zero handles. At `0280417`,
root checks, payload audits and independent lock probes still queried each directory.
[Handle counts and sync root checks](windows-directory-checks.md) cover those paths
and the remaining cost at initial admission.

The [capacity test](../../tests/contracts/libtorrent/profile/capacity.rs) timed out
on the first 10 s close at both revisions. Eight workers entered retirement within
4 ms. Of 110 busy results, 91 came from competing for the first file drain permit.
At `46a3a1f` [Windows shutdown](../../crates/ito-profile/src/session/retirement/windows.rs)
spread retries between half and all of the original delay. The unchanged release child
passed five consecutive trials, including both closes. The single permit and deadlines
were unchanged.

## Local checks at `46a3a1f`

The ordinary Windows run passed 1,522 core Rust tests. All 33 exact release receipts
were present. MSVC native Release and the subsequent AddressSanitizer run each
passed 613 Rust tests and 19 CTests. Both ran all three
[shutdown faults](../../tests/faults/profile/legacy/close.rs). The Fedora Linux 45
WSL run of `./tools/check.sh` passed 1,530 Rust tests, including the shared reopen
cases. Neither platform ignored any Rust tests. The VHDX test ran once on the earlier
qualification binary described above.

[Windows Release on CI](https://github.com/open-amu/ito/actions/runs/52698434816/job/163091808814)
at `fff8d73` reported the same 33 distinct receipts plus the three elevated file cases.

## Limits

No second computer, physical unplug, power cut, elevated same-user process query,
actual PID wrap, hibernation or fast startup cycle was tested. Simultaneous attachment
of the volume to two computers is outside the contract. A privileged CI run cannot
establish ordinary-user access or substitute for the separate VHDX test.
