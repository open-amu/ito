# File changes during native verification

2026-12-28. The [previous checks](managed-profile-registration.md) found
that a denied data request after piece submission could still interrupt
a choice. These checks compare `77d1ab6` with `2be3d6f`. The probes used
the managed profile on macOS arm64, local files, a debug build and real
libtorrent without remote peers. Scenarios cover T05, T09 and T11.
For descriptor exhaustion and substitution of the registered directory
or lock, see [managed lease audits](managed-profile-lease-audits.md).

## Between submission and inspection

Pause with two verified pieces and change the choice. In a separate
build, observe the first successful submission to the new picker.
Move the original payload, add a hard link or move the output root
immediately before the selected [disk request](../../drivers/ito-libtorrent/src/backend/transfer/tickets/request.rs).
Keep the actual file result. Restore the original name or remove the
extra link after the specified interval. Check possession, controls,
two close calls and reopening in the original process.

Run each sequence normally and with only the process lock's exit
proof capability disabled. Each mode had an intact control. At
`77d1ab6` both controls passed. All 22 short interruptions at 300 ms
left the choice unsettled. In 20 cases both close calls timed out and
reopening reported Busy. The other two let removal release the claim
after a denied write. Six additional calls entering close during the
interruption timed out too.

At `2be3d6f` the main set had 21 cases in each mode. Each included the
control, 17 short interruptions and three 1.8 s root outages. The latter
covered a read, a write and a flush. Pieces were 16 KiB, 1 MiB or 4 MiB.

| Result across both modes | Cases |
|---|---:|
| Intact controls with both pieces verified | 2 |
| Same operation recovered and both pieces verified | 32 |
| Removal cancelled the request while waiting and released the claim | 8 |

All 42 closed cleanly twice and reopened. In one 4 MiB case the link
appeared on the second native hash read, at byte 1,048,576. Removing it
after 305 ms let the same 1 MiB range finish. Each piece was submitted
exactly once. Timings vary with the host and workload.

In six more cases close was already running when the path returned.
The initial close finished cleanly in all six. In four cases a move
or link lasted three seconds. The choice stayed unanswered even
after restoration. Each [separate removal](../map/control.md) released
the claim before close. This is the remaining limit for a lasting
denial after submission.

## A root returning with a hard link

At `7fda70d` moving the output root made the read report Unavailable.
The probe put the root back and added a payload link before the group
audit. The audit reported Unauthorized.
All eight cases still blocked reopening after the extra link was removed.
At `2be3d6f` a [fresh read](../../drivers/ito-libtorrent/src/backend/transfer/tickets/policy.rs)
checked the contributing pins. Six cases recovered the original read and
both pieces. Two removals during the wait cancelled the request and
released the claim. All eight closed twice and reopened.

Across the 60 final cases above, 46 verified both pieces, ten removed
the task during the wait and four removed it after exhausting the
retries. All 18 attempts to resume reached AllVerified. All 60 allowed
two clean closes and same-process reopening. The two proof modes
contributed 30 cases each.

## Controlled requests

The [driver tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/retry.rs)
use the real picker and a writer that can refuse a named disk operation.
At baseline 14 of the final 15 selection tests failed. The control
for uncertain writes and syncs passed. All 15 passed on the final code
in one serial run and nine runs with 32 test threads. The tests include
the second 1 MiB read, shared denial retries, a repeated short read,
and removal waiting for the final group audit after cancellation.

The [bridge test](../../native/ito-lt-sys/tests/waiter/recheck.rs) first
failed with flush-only deferral. With `4ef60f1` the same write returned
its original bytes and the next read exposed no partially filled data.
Closing the session cancelled the outstanding request. The old pause
entry still refused to repeat a write.

## Scope and limits

The five commits through `2be3d6f` built individually. At `2be3d6f`
the 23 control, reselection and stop contracts passed. Twenty profile
tests passed in each proof mode. Clippy checked the recheck and throughput
measurement targets. MSVC cross-target Clippy checked the eight
[supported packages](managed-profile-retirement.md) without SQLite C linking.

On macOS arm64 the default checks passed 1,364 Rust cases and all 37
migration checksums. A protected-directory Python test requires
Windows and was skipped. Native debug and release each passed 525
Rust and 18 C++ cases, including 114 driver tests, 75 profile tests,
193 libtorrent contracts and 37 peer cases. Both passed the offline
example, static linkage and compile command checks.

On Linux arm64 with Btrfs, the address sanitizer run at `2be3d6f`
verified 1,902 source entries and passed 557 Rust and 18 C++ cases.
These included 118 driver, 75 profile, 193 libtorrent and 63 peer
cases. The offline example and linkage checks passed. No address
or leak report. All three native runs included the 15 selection tests,
two [policy cases](../../drivers/ito-libtorrent/src/backend/transfer/tickets/policy/tests.rs)
and the bridge regression. No Rust test was ignored.

Disabling exit proof exercises only that choice. No Windows, Intel Mac,
Linux x86-64 or Android runtime was tested. No physical disk eject,
remote file system, public tracker or throughput measurement.

## Root loss between restart candidates

2026-12-28, macOS arm64. [Close with two verified pieces](../../crates/ito-profile/src/playback/tests/transfer/recheck.rs),
reopen, pause the scan after the first piece and move the output root.
Wait for `Files` before returning it. At `4f8a5a7` all five runs ended
at `Incomplete`. At `0e20390` all ten ended at `AllVerified` with
the same new writer, receipt and file claim. Both files read back
exactly, network bytes stayed at zero and close was clean. All ten
repetitions with process exit evidence disabled passed too.

In a separate probe put an empty directory at the original path
before releasing the scan. Both revisions waited for the original
directory and kept both pieces in all ten runs each. The substitute
stayed empty. This order excludes the gap between moving the original
and installing its replacement.

All three [driver regressions](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/restart.rs)
failed at `4f8a5a7`. At `0e20390` each passed ten times serially
and ten times with parallel execution enabled. Failure of either
pin audit kept the same candidate. A return during the first audit
allowed a fresh copy and native verification. Two short reads with
verified pins gave one missing result. All 53 checkpoint contracts
passed, including [damage and truncation](../../tests/contracts/libtorrent/checkpoint.rs).

At `0e20390` both workspaces passed 1,370 Rust tests on macOS arm64.
All 37 migration checksums matched. One Windows-only Python check
was skipped. Native debug and release each passed 571 Rust tests.
Linux arm64 on Btrfs passed 601 Rust tests with address sanitization
and 52 additional file and root checks. No address or leak report.
Each native run passed 18 CTest cases, the offline example and the
linkage checks. All previous native cases ran along with the four
new regressions. MSVC cross-target Clippy covered eight packages
without running the Windows tests.

For the next checks see [output space, route renewal and host observations](managed-profile-space-and-routes.md).
