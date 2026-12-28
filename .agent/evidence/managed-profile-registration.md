# Managed session registration and retained files

2026-12-28. Baseline `4c21369`, final code `7f8aeac`. Local probes used
macOS arm64 debug builds, the real native driver and no remote peers.
These results extend the [selection checks](managed-profile-selection.md).
Timings below describe individual runs.
The [next checks](managed-profile-recheck-tickets.md) cover path loss
after the retained piece has reached the native picker.

## A removal before or during registration

T01, T03, T10. A coordinator retained a Ready snapshot and the caller
committed removal before the session's [first read](../../crates/ito-profile/src/coordinator/slots/tests/reading.rs).
At baseline the slot was still held after five seconds. At `1e36615`
the worker returned without a new attempt. The next scan released the
claim and replay returned the original receipt. Rerunning the worker on
the released row left it intact.

An isolated probe admitted eight such snapshots. Before admitting the
next, it observed either the first restart wait or worker exit. It left
all eight handles in the slot table until the ninth task reported
Capacity. The normal coordinator then ran. With no ordering imposed on
startup, the baseline also showed partial blockage.

| Revision | Exit proof support | Claims released | Ninth task |
|---|---|---|---|
| `4c21369` | Normal or disabled | 0 of 8 after 5 s | Capacity, no attempt |
| `da1a281` | Normal | 8 of 8 in 8.35 ms | Confirmed choice and checkpoint in 32.67 ms |
| `da1a281` | Disabled | 8 of 8 in 9.50 ms | Confirmed choice and checkpoint in 54.94 ms |
| `7f8aeac` | Normal | 8 of 8 in 42.19 ms | Confirmed choice and checkpoint in 101.06 ms |
| `7f8aeac` | Disabled | 8 of 8 in 24.66 ms | Confirmed choice and checkpoint in 78.04 ms |

Time starts just before the first stale admission. The final repeat ran
alongside full checks. All six profiles closed cleanly. Disabling the
process lock's exit proof capability in a temporary copy exercises
that decision only.

T03, T11. With a [bound writer](../../crates/ito-profile/src/coordinator/slots/tests/registration.rs)
and a checkpoint, late removal and a new unsent choice each kept the
slot for five seconds at `28a6fa9`. At `cebadba` each yielded the slot.
Without independent proof, ExitProof remained visible and release
was refused until the original writer stopped. Five process interruption
cases passed, including a ninth writer and an unanswered create.

After registration, an [exclusive drain](../../crates/ito-profile/src/coordinator/slots/tests/drain.rs)
held across removal delayed the worker at `cebadba`. At `da1a281` the
coordinator reported Files without a session. Release followed return
of the lock. During [close](../../crates/ito-profile/src/coordinator/slots/tests/close.rs)
a superseded create with an offline root still failed with Unavailable.
At `449966b` the worker retained the claim, waited for the original
root, completed release and allowed shutdown certification.

## Retained pieces before submission

T05, T09. At baseline a temporary move or hard link after picker reset
could cost both retained pieces of a two-piece fixture. At `28a6fa9`
a [denied read](../../drivers/ito-libtorrent/src/disk/tests/reselection/paths.rs)
retained its bit for up to seven retries across the whole choice.
A successful read between denials did not replenish that allowance.
Ordinary reads and writes remained fenced for the pending piece.

A repeat at `da1a281` exposed a cached path check. A read succeeded
on the original descriptor after a move. The next audit rejected a
native read during verification. With controlled permit expiry a
native write failed instead. In both cases a later stop remained
unresolved. At `92d9dc6` [both warm pins](../../tests/platform/roots/payloads/positioned/audit.rs)
required a fresh path check. The payload returned before the boundary
file and could be read independently. The controlled move passed.

In an isolated 32 MiB fixture the writer held 2,048 verified pieces
of 16 KiB. Immediately before reading piece 1,024, counting from zero,
the probe changed the path. Temporary changes lasted about 300 ms.
The table counts pieces verified on the new paused picker.

| Event | `4c21369` | `7f8aeac` |
|---|---:|---:|
| Intact | 2,048 | 2,048 |
| Temporary extra hard link | 1,024 | 2,048 |
| Temporary move | 1,024 | 2,048 |
| Permanent move | Unmeasured | 1,024 |

At `7f8aeac` the two temporary changes yielded one native submission
per piece after one reset and one priority change. The permanent move
spent the shared allowance once. All cases drained, released and joined.
The 13 smaller probes also covered earlier restoration, deletion,
replacement, stop during the wait and late replies. A longer or repeated
outage can still cost pieces. See [rechecking](../../docs/design/file-selection.md#改选).

## A denied ticket after submission

T03, T05, T09. At `92d9dc6` a denied native read or write left the
[selection](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests.rs)
unanswered and hid the stop page even after closure. At `7f8aeac`
inspection still returned Unknown. An independently granted stop
produced three stopped, closed and detached children. Disconnect alone
still reported the original failure. An uncertain write, failed sync
or failed final close produced no stop page.

An isolated contract denied the real writer's second write. At
`92d9dc6` the stop was uncertain and release failed. At `7f8aeac`
early release still failed, then stop drained, a late observation had
no effect, release succeeded and the driver joined without a third write.

Another probe created an extra hard link inside one actual native Read
or Write ticket and removed it as soon as the file operation returned.
At `92d9dc6` both stops were still uncertain after two seconds and
both joins failed. At `7f8aeac` both data operations still failed.
Inspection left the choice unanswered, and stop, release and join all
succeeded. Original payload bytes matched in both cases.

## Verification and limits

All seven code commits built separately. At `7f8aeac` all 23 focused
control, reselection and stop contracts passed. Twenty profile cases
passed normally and again with proof support disabled. The four native
interruption cases passed 100 repeated runs on the final implementation.
Clippy checked the two affected native measurement targets with
warnings denied.

On macOS arm64, native debug and release each passed 511 Rust and
18 C++ tests. Each ran all 14 new native regressions, 193 libtorrent
contracts and 37 peer cases. Static linkage and the offline example
passed in both builds.

The macOS default run passed 1,364 Rust cases and all 37 migration
checksums. One Python fixture requires a protected Windows directory
and was skipped. The separate Linux arm64 file system run passed all
47 cases including the new warm-pin test.

On Linux arm64 with Btrfs, the address sanitizer run at `7f8aeac`
verified 1,897 source entries. All 543 Rust and 18 C++ cases passed,
including 105 driver tests, 75 profile tests and 63 peer cases.
Linkage and the offline example passed. No address or leak report.
No Rust case was ignored on either platform.

Cross-target Clippy passed for the [eight MSVC packages](managed-profile-retirement.md)
without linking SQLite C. No Windows, Intel Mac, Linux x86-64 or
Android runtime tests. No remote volume, physical eject, public tracker
or large-transfer throughput measurement. These checks supply no
missing exit proof and do not establish a timing guarantee.
