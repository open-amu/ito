# Exit proof across a remount

2026-12-29. The [decision](../decisions/exit-needs-independent-proof.md) gives the assumptions.
Production code at `5e7a217d`. The two subsequent test commits through `7e48b481` exercise
individual constraints, process namespaces and sync failures. All results below are local.

## Reproductions

On macOS 27.3.1 arm64, both [regressions](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen.rs)
failed against `2030ffe7` before the fix. The child held a bound writer without a seal.
The parent waited at a pipe barrier and verified the child's termination by SIGKILL.

| Condition | Before | After |
|---|---|---|
| Child killed, its device observation differs | No proof for the bound execution | Proof available |
| Child closes its descriptor and lives, independent lock succeeds | Open issued proof for that live execution | Both opens and restore return `Busy`, record unchanged. Proof available after kill |

## macOS arm64

The [image supervisor](../../tools/ci/remount_macos.py) and [probe](../../tests/src/bin/remount_probe/process_lock.rs)
used debug builds and disposable images. One run per cell at `cf6e5398` with the probe added
and one per cell at `5e7a217d`. All six old cases failed. All six new cases passed.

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
separated activation, recovery, mark commit, truncation, write, file sync and directory sync
from registration. No excluded execution gained proof on either subsequent open. Separate tests
forced each sync to fail. We did not cut power. The [v15 upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/v15.rs)
preserved four claims including a bound execution and an unanswered create. A
[kill during activation](../../adapters/ito-sqlite/src/open/tests/interruption/v15.rs) left a restorable backup.

Both `./tools/check.sh` and `./tools/check.sh native` passed. They started at `5e7a217d`
before the extra SQLite tests. The ordinary check reported 1,492 passing Rust tests and
skipped a Windows-only Python test. At `7e48b481` the complete SQLite library suite passed
368 cases, up from 364. The filters `process_lock v15 open::tests::catalog` passed 35 cases.
The six [managed fault cases](../../tests/faults/managed/process_lock.rs) and
seven [startup tests](../../crates/ito-profile/src/profile/startup/tests.rs) passed. The latter
used a controlled clock to bound contention and check that each attempt released its locks.
The native check passed 18 bridge cases, 160 profile tests, 200 managed contracts, 38 peer
tests and the offline example.

## Linux arm64

Debian bookworm-slim container, temporary Btrfs volume. The SQLite filters `process_lock v15`
passed 26 cases at `5e7a217d` and 30 at `7e48b481` with the extra tests for failed syncs and
schema checks. The latter comprised 24 lock cases and six v15 cases, including two
environment-driven entry points.
The [remount entry](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/remount.rs)
also ran separately with both FIFOs active. Both owner states passed on the same mount.
The child closed the descriptor in the live case. Device changes were simulated in unit tests.

The [Linux script](../../tools/ci/remount.sh) still needs CI to exercise loop-device changes on
XFS, ext4 and Btrfs and the writable Btrfs snapshot with matching file numbers, contents and UUID.
No Linux x64, Windows or mobile qualification was run.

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
