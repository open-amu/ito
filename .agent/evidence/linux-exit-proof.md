# Linux exit proof across containers

The [decision](../decisions/exit-needs-independent-proof.md) explains when a disk observation
can support a handoff. The [x64 jobs](#linux-x64-ci) ran the production check on three filesystems.

## Local arm64

2026-12-29. Linux arm64, kernel 7.3.7-orbstack, Debian bookworm-slim, Rust 1.99.1 debug builds.
Local runs used private Docker volumes on Btrfs. No added capabilities,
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

## Linux x64 CI

2026-12-30 UTC, Ubuntu 26.04.1 LTS x86-64, runner image 20261214.36.1. PR #81 head `ec210b00`,
merge checkout `d6ba6ec8`, [run 52660771380](https://github.com/open-amu/ito/actions/runs/52660771380/attempts/1),
attempt 1. Both [Core (Linux)](https://github.com/open-amu/ito/actions/runs/52660771380/job/162968271760)
(45 min 12 s) and [Native (Linux, debug)](https://github.com/open-amu/ito/actions/runs/52660771380/job/162968341821)
(28 min) passed. These results cover those jobs only. A separate release WAN contract failed
and the macOS job received no runner in this attempt.

Each job ran the [harness](../../tools/ci/remount.sh) once per filesystem with production support
enabled by `217fc073`. The [earlier x64 probe](engine-exit-proof.md#linux-x64-ci) used a test switch.
Each sequence triple below is the initial attachment to loop 0, a fresh attachment to loop 0
and a switch to loop 1. In between, a lazy unmount and remount kept the initial sequence,
excluded a second lock and allowed it after close. The separate ext4 UUID change is outside the triples.

| Filesystem | Core diskseq | Native debug diskseq | Hidden owner | Killed and visible owners |
|---|---|---|---|---|
| XFS | 12 → 14 → 16 | 12 → 14 → 16 | 1 passed per job | 1 passed per job |
| ext4 | 18 → 20 → 22 | 18 → 20 → 22 | 1 passed per job | 1 passed per job |
| Btrfs | 26 → 28 → 30 | 26 → 28 → 30 | 1 passed per job | 1 passed per job |

In every group the hidden-owner marker and **two separate single-test passes** appeared, 12
dedicated tests in all. The [fixture](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/remount.rs)
checked an unchanged valid record and different disk observations. The new PID namespace could
lock the file while the old owner was alive but got no proof on either open. A visible living owner
without its descriptor gave `Busy` on both open paths and kept the record unchanged. Both killed
owners yielded proof. Each Btrfs job created a writable snapshot with matching UUID, inodes and
bytes but a different subvolume. Only the source yielded proof.

| Core only | Live container | After SIGKILL in a new PID namespace | Changes after handoff | Early-close control |
|---|---|---|---|---|
| XFS | Both opens busy | Recovered, second open matched | 0/200 | 1/1 |
| ext4 | Both opens busy | Recovered, second open matched | 0/200 | 1/1 |
| Btrfs | Both opens busy | Recovered, second open matched | 0/200 | 1/1 |

Core also passed the [inherited descriptor case](../../adapters/ito-sqlite/src/process_lock/file/tests.rs)
and the [live disk check](../../adapters/ito-volume-sys/src/linux/disk/tests.rs) on all three mounts.
The container probe used a test backend and verified the original file claim and next generation.
In run 52654597017 at `0a4021fe` the kernel recycled the owner's PID namespace number on XFS.
The supervisor stopped before recovery. At `ec210b00` an idle shell kept the reused number
occupied on each filesystem. Exactly one distinct successor opened each profile for recovery.

Physical hot removal, changes to a real multi-device Btrfs array, power loss and a deployment
with hidden procfs entries remain unverified. These checks do not cover Windows or mobile exit proof.

## Concurrent child startup

2026-12-30. The [ext4 replay](https://github.com/open-amu/ito/actions/runs/52767909592/job/163324899732)
on Linux x64 at 1af7315d reported `Busy` from the interrupted owner replacement
test. It had no process or syscall trace. The exact inheriting process is unknown.

The same production lock path at 572230e3 reproduced the failure under a
[controlled interleaving](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/handoff.rs).
Kill a bound writer, then kill its successor before the owner write. Recover,
hold a duplicate of the lifetime descriptor through startup cancellation and
immediately recover again. On Linux arm64 Btrfs a separate child kept that
description until the second open returned. It got `Busy`. Closing the store
had already released the database lock. The synced owner record had changed.

An ordinary SQLite open after a certified shutdown also returned `Busy`.
On macOS arm64 and Linux arm64, duplicates held over a rejected startup,
successful close and [root registration](../../adapters/ito-fs/src/root/tests.rs)
showed the same delay. A managed open can exhaust its budget in this interval.

At 0004383a the two root, two host lock and 39 SQLite lock tests passed on
isolated Linux arm64 Btrfs in debug and again in release with one test thread.
macOS arm64 debug passed 38 corresponding cases and 53 root contracts.
Confirmed immediate handoff while the child lived, the original double recovery,
continued exclusion when the owner died, an outstanding check and failed sync.
Readers and writers still prevented drain after registration changed hands.
No timing inference, physical disconnect or live kernel trace of the CI failure.

## File group handoff

2027-01-02, base 815f5f3b. Core Linux run 53265169190 failed at
`reservations.rs:107` with `writer: Busy` during parallel child fixtures.
The log identifies no individual lock holder. On macOS arm64 and isolated Linux
arm64 Btrfs, duplicating the read group's directory description across drop
reproduced that failure. The copy models inheritance up to close-on-exec.
After its last close the same writer succeeds. Before tracking leases the
synchronized probe received `launch` when it expected `waiting`.

Unix fixture launch now waits for the last test lease and excludes acquisition
only through spawn. The application parent test and pending audits cover their
own pins. No release, retry or deadline changed in the adapter. See
[the probe](../../adapters/ito-fs/src/read_group/tests.rs) and [launch](../../adapters/ito-fs/src/guard/children.rs).
Ran `cargo test -p ito-fs --offline --locked --lib --test pending_audits`
on macOS (99 + 3) and Linux (97 + 3, five runs with 24 threads and one with 1).
