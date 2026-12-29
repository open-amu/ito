# Linux exit proof across containers

2026-12-29. Linux arm64, kernel 7.3.7-orbstack, Debian bookworm-slim, Rust 1.99.1 debug builds.
The [decision](../decisions/exit-needs-independent-proof.md) explains when a disk observation
can support a handoff. Results here use private Docker volumes on Btrfs. No added capabilities,
host PID namespace, external networking or remount privileges were needed.

## A killed container before the first seal

The [supervisor](../../tools/ci/container_restart.py) starts a [writer](../../tests/src/bin/remount_probe/process_lock.rs)
as PID 1. The writer binds one task, checks it has no checkpoint, closes SQLite and retains
the lifetime lock. A separate observer tries both opens. Only after SIGKILL, exit status 137
and removal of the owner container does the supervisor create the successor. It requires the
same boot and a different PID namespace before opening the profile.

| Run | Live owner | After SIGKILL |
|---|---|---|
| Reproduction `3930ef5a`, product at `a8bea9aa` | Both opens busy | Open succeeded but the bound execution lacked proof |
| `9829d0dd`, enabled code | Independent lock conflicted, both opens busy, record unchanged | Proof available, exclusive custody transferred, next generation ready |

The second open at `9829d0dd` retained the recovered snapshot and the complete original manifest.
Each row describes one run. No network transfer or native driver was involved. The boot and
namespace check ran inside each container. The volume probe observed partition 259:2 with
whole-disk sequence 11. The local kernel exposed neither loop control nor XFS or ext4.

## Lock handoff and negative controls

- At `9829d0dd`, the [eight-thread probe](../../adapters/ito-volume-sys/tests/late-writes.c)
  used one 1 MiB slot per writer. The supervisor sampled all bytes after taking the lock and
  again after reaping the killed owner. Zero of 200 kills showed a change. In the control the
  owner closed the lock early and waited for the first sample before writing. One of one changed.
  This checks visibility at handoff. It does not simulate a power cut.
- At the same commit, 19 volume tests passed, including a live file and directory and
  [sysfs fixtures](../../adapters/ito-volume-sys/src/linux/disk/tests.rs). Missing attributes,
  device mismatches and incomplete or changing Btrfs membership were simulated. No physical
  multi-device array was tested.
- At `9829d0dd` all 20 process tests, 377 SQLite library tests and six [managed handoff
  cases](../../tests/faults/managed/process_lock.rs) passed. The 38 SQLite cases selected by
  `process_lock v15` include descriptor loss, inheritance across a kill and the
  [record decision table](../../adapters/ito-sqlite/src/process_lock/file/record/linux/tests.rs).
  The count includes child and environment-driven entry points. A separate run drove the
  [remount fixture](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/remount.rs) through
  its pipe barriers on the original mount.
- In two further runs based on `9829d0dd`, a living child dropped its descriptor and an observer
  in another Docker PID namespace acquired the lock. Only the observer's disk reading was simulated
  by adding one to the sequence. Both opens withheld proof. In the control, bypassing the disk
  comparison failed the first proof assertion. The supervisor verified the child was still alive
  by killing and reaping it at the end of each run. Neither run detached the disk.
- Before the fix, `Unknown` always withheld proof, so negative cases alone could pass even with
  no disk observation. In isolated builds the intended assertions detected all 27 single changes
  to the observation code in `2e68b5c4` and 23 record and handoff changes based on `217fc073`.
  Directory order initially hid the missing sort. Relabelling partitions exposed it.
  A further build omitted disk capture at publication. Its live check passed and the replacement
  container failed at the proof assertion. Build failures and empty filters did not count.

## Linux x64 pending CI

`217fc073` enabled the production path. The [earlier x64 results](engine-exit-proof.md#linux-x64-ci)
used a private test switch that has since been removed. No x64 results for this change yet.

| Scheduled by the [Linux harness](../../tools/ci/remount.sh) on XFS, ext4 and Btrfs | Scope still unverified |
|---|---|
| Core and Native debug | Lock conflict after lazy unmount, new disk sequences for both same and different loop numbers |
| Core and Native debug | Killed owner, visible live owner after lock loss, hidden live owner on a changed disk, Btrfs snapshot exclusion |
| Core | Container death and second open, inherited descriptor, live disk readings and late writes with the early-close control |

No physical hot removal, hidden procfs deployment, Windows or mobile run was made for this change.
