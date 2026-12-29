# Exit proof across a remount

2026-12-29. The [decision](../decisions/exit-needs-independent-proof.md) gives the assumptions.
Local arm64 checks through `868e85a8` and Linux x64 CI at `d9590f66` used Rust 1.99.1, debug builds.

## Reproductions

On macOS 27.3.1 arm64, both [regressions](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen.rs)
failed against `2030ffe7` before the fix. The child held a bound writer without a seal.
The parent waited at a pipe barrier and verified the child's termination by SIGKILL.

| Condition | Before | After |
|---|---|---|
| Child killed, its device observation differs | No proof for the bound execution | Proof available |
| Child closes its descriptor and lives, independent lock succeeds | Open issued proof for that live execution | Both opens and restore return `Busy`, record unchanged. Proof available after kill |

## macOS arm64

### Reused PID and record replacement

At `2218c537`, a [non-root observer](../../adapters/ito-process-sys/src/darwin/tests.rs)
used its own boot and start time with PID 1. That PID was occupied by launchd, which belongs
to another user and started earlier. The old lookup gave `Unknown`. A separate
[SQLite case](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/coverage.rs)
killed a child with an unsealed binding and supplied the same simulated reuse in a valid
record. The first reopen lost exit proof. No kernel PID wrap was needed.

Both tests passed after `f58db8e0`. The ordinary user read the distinct start time through
`KERN_PROC_PID` and classified the old owner as `Gone`. Two reopens retained both proof
and the original mark. The SDK's 64-bit `kinfo_proc` was 648 bytes, with start time at 0,
status at 36 and PID at 40. At `868e85a8` all 12 process tests passed. Each of 12
independent changes to decoding or classification caused the expected failure.

Before `864093e6`, killing an opener immediately before the write left zero bytes.
After the change, a full 132-byte record survived this cut. A kill just before publishing
release during startup cancellation also kept proof usable on two reopens. Short and long
records were repaired without reviving coverage. All six interruption cases passed.

### Remounts and crash tests

The [image supervisor](../../tools/ci/remount_macos.py) and [probe](../../tests/src/bin/remount_probe/process_lock.rs)
used debug builds and disposable images. One run per cell at `cf6e5398` with the probe added
and one per cell at each of `5e7a217d` and `868e85a8`. All six old cases failed.
All six passed at each of the two later commits.

| Owner at detach | Device on return | APFS | Journaled HFS+ |
|---|---|---|---|
| Killed | Changed | Recovered | Recovered |
| Stopped but alive | Reused | Busy, then recovered | Busy, then recovered |
| Stopped but alive | Changed | Busy, then recovered | Busy, then recovered |

For each living owner the new mount allowed an independent lock. Both `ProcessLock::open` and
`SqliteStore::open` returned `Busy` with byte-identical records. In all six cases, after death,
the successor obtained exclusive custody and retired the unsealed binding. The task was `Ready`
in the next generation, with the same file claim and an identical snapshot on a further open.

The [seven kill points](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/interruptions.rs)
separated activation, recovery, mark commit, record preparation, write, file sync and directory sync
from registration. No excluded execution gained proof on either subsequent open. Separate tests
forced each sync to fail. We did not cut power. The [v15 upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/v15.rs)
preserved four claims including a bound execution and an unanswered create. A
[kill during activation](../../adapters/ito-sqlite/src/open/tests/interruption/v15.rs) left a restorable backup.

### Full checks

At `868e85a8`, `./tools/check.sh` passed with 1,502 passing Rust tests including 372
SQLite cases. A Windows-only Python test was skipped on macOS. `./tools/check.sh native`
passed all 18 bridge cases, 160 profile tests, 200 managed contracts, 38 peer tests
and the offline example.

Both checks also passed in the run that started at `5e7a217d`
before the extra SQLite tests. The ordinary check reported 1,492 passing Rust tests and
skipped a Windows-only Python test. At `7e48b481` the complete SQLite library suite passed
368 cases, up from 364. The filters `process_lock v15 open::tests::catalog` passed 35 cases.
The six [managed fault cases](../../tests/faults/managed/process_lock.rs) and
seven [startup tests](../../crates/ito-profile/src/profile/startup/tests.rs) passed. The latter
used a controlled clock to bound contention and check that each attempt released its locks.
The native check passed 18 bridge cases, 160 profile tests, 200 managed contracts, 38 peer
tests and the offline example.

## Linux arm64

At `868e85a8` in a Debian bookworm-slim container, 20 [process tests](../../adapters/ito-process-sys/src/linux/tests.rs)
passed. The live kernel reported zero offset and matching time namespaces for the reader and
its children. Two tests using different namespace numbers and equal offsets gave `Unknown`
at `2218c537`. With the fix, injected comparable clocks distinguished a live process,
a reused PID and an absent PID. A 1 ns difference, a different PID namespace or unusable
offsets withheld proof. Tests for a kernel without time namespaces used injected observations.
Removing each of 12 checks independently triggered its expected failure.

**Container limit.** A restart within one boot can change the PID namespace. An open then
ends earlier coverage and may leave a task killed before its first seal permanently blocked.
The [decision](../decisions/exit-needs-independent-proof.md) explains the deployment choices.
No killed profile was recovered across an actual container restart. Neither a system with
hidden processes nor a sandboxed macOS app was exercised.

On a temporary Btrfs volume the SQLite filters `process_lock v15` passed 33 cases at
`868e85a8` (27 lock and six upgrade cases). Two are environment-driven entry points.
Earlier runs of the same filters
passed 26 cases at `5e7a217d` and 30 at `7e48b481` with the extra tests for failed syncs and
schema checks.
The [remount entry](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/remount.rs)
also ran separately with both FIFOs active. Both owner states passed on the same mount.
The child closed the descriptor in the live case. Device changes were simulated in unit tests.

## Linux x64 CI

2026-12-29, Ubuntu 26.04.1, PR #80 head `d9590f66`, merge checkout `9e2e7a70`.
In run 52582112541, attempt 1, both jobs ran the [remount script](../../tools/ci/remount.sh).
Each ran one dedicated SQLite test per filesystem. All six passed. Device numbers below
are `st_dev` at the mount root. Btrfs can reuse a synthetic number across loop devices.

| Job | Loop | XFS | ext4 | Btrfs |
|---|---|---|---|---|
| Core (Linux) 162701424975 | 2 → 3 | 1794 → 1795 | 1794 → 1795 | 56 → 56 |
| Native (Linux, debug) 162701557757 | 0 → 1 | 1792 → 1793 | 1792 → 1793 | 57 → 57 |

A killed owner yielded proof after remount. A second owner closed its descriptor before
unmount and stayed alive. An independent lock succeeded, yet both opens returned `Busy`
and preserved the record byte for byte. After SIGKILL that owner also yielded proof.
In each job the writable Btrfs snapshot matched the source UUID and both files' inode
numbers and bytes. Subvolume IDs differed. The snapshot received no proof and the source did.

The private test binary checked exit proof only. Forced detach with open descriptors and
full task retirement were outside this probe. Linux x64, Windows and mobile remain unqualified.

## Independent guard checks

Each change ran alone in an isolated source copy. A detection required a failing test of
the affected behaviour. Compilation errors and empty filters did not count.

- macOS arm64, `5e7a217d` through `7e48b481`. All 57 changes to lock checks, record fields,
  publishing, release, coverage and independent lock conflict were detected. All 23 changes to
  the migration, constraints and validation were detected after strengthening tests for eight
  that had been masked by other checks. The eight retry changes were also detected.
- [Process identity](../../adapters/ito-process-sys/src/tests.rs) at `b66dfe8c` passed ten tests
  on macOS arm64 and twelve on Linux arm64. A real child covered life, exit and reaping.
  Injected observations covered PID reuse, a different boot and uncertain results.
  Across both systems 26 independent changes were detected.
- Linux arm64, `d923598a`. Six [volume tests](../../adapters/ito-volume-sys/src/linux/tests.rs)
  passed. All eight changes to missing ioctl and error classification were detected.

## Earlier scope

On 2026-12-27, based on `7592c48` on both arm64 targets, a live thread with writer handles blocked
both opens after database close and guard abandonment. An [inherited descriptor](../../adapters/ito-sqlite/src/process_lock/file/tests.rs)
held the lock past SIGKILL. The [shutdown checks](../../adapters/ito-sqlite/src/process_lock/tests.rs)
required all registrations to return. Replacement, deletion, truncation, an ordinary host,
restore and local registration withheld coverage.
