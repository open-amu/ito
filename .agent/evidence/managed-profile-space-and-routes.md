# Managed recovery, discovery and host observations

2026-12-28. Compare `13a1ac6` with the changes through `e9ef9cb`. Local
checks used the native managed profile, test files and isolated peers.
See the [previous file checks](managed-profile-recheck-tickets.md).

## Full output volume

On arm64 macOS, create a fresh 192 MiB APFS image for each run. Keep SQLite
outside it. Use the two 16 KiB v2 pieces from the [transfer tests](../../crates/ito-profile/src/playback/tests/transfer.rs).
Verify and sync the first piece. Fill a separate anonymous file until a
4 KiB write fails with ENOSPC. Submit the second piece on the same writer.
Keep its task, claim and execution unchanged through a 500 ms watch.

The old profile reported Files, Backend and then NetworkConfirmation.
It never showed DiskFull in ten seconds. The new file and session logic
through `40c458b` reported DiskFull with FreeSpace in all ten trials within
0.490 to 0.565 seconds. A second observation still reported OutputFull.
Drop the filler, then run one of the following procedures.

| Action after freeing space | Result |
|---|---|
| Pause, wait for handoff, resume, recheck and submit the missing piece | 5/5 clean closes. Reopen in the same process, read both files byte for byte and close cleanly again |
| Close immediately, reopen, recheck, then submit the missing piece | 5/5 clean closes before and after reopen. The original receipt, control version and first piece survived |

Both builds used the same pinned C++ archive. The only subsequent change
in the corresponding driver test was a direct error assertion. All writes
in this experiment used the original system calls.

In a separate instrumented build, fail a write after 2 KiB, a direct
flush, the sync of an issued pause and a close awaiting free space.
All four retained the original writer and later closed cleanly.
An unrelated I/O failure left an unconfirmed create with ExitProof.
The [driver tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary.rs)
exclude unknown writes, missing replies and failed syncs from automatic handoff.

At `d2d514c` a fault during a pending selection could delay sync of either
the original or the unused pins. The original action or a separate stop
finished after the volume became writable. A 256-byte partial write while
checking the installed choice left the action pending. An independent
removal closed all three lifetimes. Direct close without removal timed out
as required by the [selection contract](../../docs/design/file-selection.md#改选后已有的数据).
See the [decision](../decisions/output-space.md).

## Tracker renewal

With an isolated loopback peer on Linux arm64 and Btrfs, the original
managed download made no fresh request within 15 seconds after resume.
The [controlled clock](../../tests/contracts/selection/discovery/reopen.rs)
still showed 7,195 seconds remaining after the route changed.

With the route changes in `455e39f`, the [isolated transfer](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs)
finished the remaining payload from a fresh peer after pause and resume,
after a connection change and after lowering the limits alone. A separate
1,800 second minimum produced TrackerInterval. All four scenarios together
took 29.72 seconds. The 21 discovery contracts cover successful and
discarded replies, active connections, backoff, repeated changes, private
sites and clock boundaries. See the [schedule](../decisions/tracker-renewal.md).

Repeating the four scenarios at `e9ef9cb` took 29.03 seconds. For each
completed download, the first peer supplied 64 KiB, the replacement
supplied 192 KiB and the receiver checked all 256 KiB with no duplicate
blocks. The minimum interval prevented both reconnection and a new request
in the fourth case. All four profiles closed cleanly.

## Recheck and host API

On macOS arm64, alternate release builds in two ABBA rounds. Reopen
an offline v2 task with 256 verified 16 KiB pieces. Resume, wait for
the checkpoint, verify possession of every piece and close. Both builds
reported zero network bytes. Medians of four runs per build follow.

| Pending hash wait | Resume to checkpoint | Whole process CPU, user plus system |
|---|---:|---:|
| 10 ms | 3.642 s | 0.315 s |
| 1 ms at `e48d7d7` | 0.508 s | 0.204 s |

This small fixture measures local scheduling. It does not estimate
transfer speed or phone battery use. The [turn test](../../crates/ito-profile/src/session/actions/tests.rs)
checks that a new control still preempts the delay.

The [network tests](../../crates/ito-profile/src/session/network/tests.rs)
observe the recheck after restoring the root with and without a real
network switch. With two writers and one connection, the refused activation
shows NetworkConditions. Raising the budget to two clears it. The budget
regression passed five additional runs at `e9ef9cb`.
All four [host tests](../../crates/ito-profile/tests/host.rs) passed at
`8470fed`, including a nonempty survey constructed from profile exports.

## Platform checks

The iOS simulator installation on the hosted base exceeded 90 seconds.
At `6a80253` the installation has the same 240 second limit as boot.
The 120 second installation fixture and failure controls passed. A fresh
local simulator completed provisioning, readback and the TLS exercise.

Two Linux UBSan startup children on the hosted base exited without
completion markers. With the same cases under descriptor pressure,
arm64 GCC 12 also reported invalid virtual pointers on valid C++ control
objects. With descriptors available the controls passed. At `40c458b`
only those two child processes use a separately built and audited
plain native test. The parent and other tests retain instrumentation.
Ten consecutive focused runs completed. Every child must exit successfully
and emit its exact marker. See the [runner](../../tools/native/descriptor_tests.py).

## Integrated checks

The following runs include the implementation through `e9ef9cb`.

| Platform and command | Result |
|---|---|
| macOS arm64, `./tools/check.sh` | 1,386 Rust tests and 37 migration checksums passed. One Windows-only Python test was skipped |
| macOS arm64, `./tools/check.sh native` | 589 Rust tests and 18 CTest cases passed |
| macOS arm64, `./tools/check.sh native --release` | 589 Rust tests and 18 CTest cases passed |
| Linux arm64, Btrfs, `./tools/check.sh native --sanitizer undefined` | 620 Rust tests, 18 CTest cases and seven UBSan linkage checks passed with the two startup children described above |
| Linux arm64, `./tools/check.sh network wan --unshaped` | 25 of 25 tests verified, including managed reconnection. The plain run took 128.12 s including the isolated prechecks |

## Hosted checks and the Windows recheck fixture

At `1b7e666` the [Linux x86-64 UBSan job](https://github.com/open-amu/ito/actions/runs/52338281268/job/161874784485)
passed all three descriptor cases. The [iOS simulator step](https://github.com/open-amu/ito/actions/runs/52338281268/job/161874784288)
passed the keychain and TLS checks. In the [Windows release job](https://github.com/open-amu/ito/actions/runs/52338281268/job/161874784362)
the test tried to move the registered root. Windows reported sharing
violation 32 before the observation. The [directory handle](../../adapters/ito-winfs-sys/src/open/native.rs)
permits concurrent reads and writes but excludes deletion.

The portable reopen and the additional Unix root outage are separate
cases. Each observes the paused writer before accepting the inherited
selection, once with a usable network and once during a switch.
Overlaid on `13a1ac6` on
macOS arm64, both tests falsely reported NetworkConditions on the usable
network. With the same tests on `1b7e666`, both passed four consecutive
runs. Neither case changes production handle sharing.

## Public tracker observations

On macOS arm64 at `1b7e666`, one public release run per trigger received
no new byte within 25 s of resume, a network switch or lower limits.
Remaining waits ranged from 789 to 966 seconds. On 2026-12-28 at
`1b3ff4f1`, a single instrumented debug writer with one initial tracker
lookup reported the first payload counter increase after 5.129 s on resume
and 15.422 s after a switch. Lower rates alone yielded none within 25 s.
Each increase was just 85 bytes. These samples prove neither sustained
throughput nor a verified piece. The profile closed cleanly.

On isolated Linux arm64, the new [contract](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs)
with the `00859b4b` driver timed out after resume. At `1b3ff4f1`, all
25 unshaped WAN tests and 13 HTTPS cases passed. With a 1,800 s minimum
the same public peer completed the remaining 192 KiB after resume, a switch,
lower connection limits or just lower rates. Private peers stayed disconnected.
