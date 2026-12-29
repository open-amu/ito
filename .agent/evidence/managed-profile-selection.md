# Managed selection and interrupted transfer

2026-12-28, macOS arm64 unless specified. The baseline is `f1c7222`.
The [preceding checks](managed-profile-retirement.md) covered output
root outages. These cases also exercise a single missing payload,
capacity pressure and a selection retaining verified bytes.
The [next checks](managed-profile-registration.md) cover stale admission,
temporary path changes and a denied native ticket during verification.

## Before the grant

T01, T03, T09. [Pause and removal](../../crates/ito-profile/src/coordinator/tests/selection.rs)
each committed after scheduling the selection but before reading the
control snapshot. At the baseline both produced Backend with a live
binding. At `1f9b194` the same writer confirmed the original choice
paused, or stopped and released without confirming it. Both kept the
accepted version and receipt. The [ordering contracts](../../tests/contracts/selection/ordering.rs)
still rejected a stale plan at the runtime boundary.

## During a write

T05, T09, T11. [The first piece](../../crates/ito-profile/src/playback/tests/transfer/interruption.rs)
passed native verification. Moving a selected file, adding a hard link
or moving the task directory denied the next write. At `8ada210` all
three cases exhausted the bounded wait after restoration. At `1015875`
the claim and execution remained stable while access was denied.
After the originals returned, a fresh execution verified piece zero
and reported the other piece missing. An intervening pause survived
handoff. All three finished and closed on the original profile.

T10. With eight occupied slots, [a ninth task](../../crates/ito-profile/src/coordinator/tests/root.rs)
could cause the parked first writer to lose its inherited choice while
a single payload was missing. At `a191af0` both the missing payload and
missing directory cases retained that choice until return and an
available slot. A [busy read](../../crates/ito-profile/src/coordinator/parking/tests.rs)
kept Files for the same intent. A [fresh profile](../../tests/contracts/libtorrent/profile/survivors.rs)
could still reject a permanently lost selection.

## After the grant

T05, T09. Before `72f7396`, [deleting the candidate](../../tests/contracts/libtorrent/control/deletion.rs)
left the first choice, a paused replacement and a running change with
Storage(Unauthorized) and no answer. A [superseding stop](../../tests/contracts/libtorrent/control/outage.rs)
exceeded its deadline. All four cases passed with the prepared exchange.
The paused picker kept its verified piece. The running picker could
still require pause. The stop waited for both groups to close.

At `72f7396` a missing root during the copy of a verified slice could
refuse the replacement. After reset a failed [staged read](../../drivers/ito-libtorrent/src/disk/tests/reselection/failures.rs)
lost its candidate. At `d270c8f` both retained the original operation
while the audit also reported unavailability. A root returning between
the failed read and audit still caused an error. At `f26a829` one fresh
read recovered the piece without repeating a write.

An independent offline probe in isolated debug builds synchronized
directory moves with the first actual read after reset. At `72f7396`
confirmation failed and both removal timings exceeded 20 seconds.
At `f26a829` confirmation, stop while away and stop after return passed
twice each. Each change sent reset and priorities once. Confirmation
rechecked the piece once. Removal allowed at most one recheck and
withheld release until stop. A return during the audit passed too.
At that revision [truncated files](../../tests/contracts/libtorrent/reselection.rs)
could still cause refusal before reset or a terminal failure after it.

## Seventh review checks

In an archive of `ced5a53`, seven focused profile cases passed both
normally and with exit proof support disabled. In each configuration
the two selection races passed another 20 times each, for 94 passes
including repetitions. Disabling proof on macOS does not exercise
another platform's locks.

The earlier default run encountered Busy once on immediate
[same-process reopen](../../tests/faults/managed/process_lock/successor.rs).
The log did not identify the lock. The unmodified test passed ten
isolated runs. All 11 managed process tests passed three further runs
at normal parallelism. No retry or assertion change was made.

The final macOS run passed 1,357 Rust tests across both workspaces.
One Windows-only Python test was skipped. Native debug and release
each passed 488 Rust tests, 18 C++ tests, static linkage checks and
the offline managed profile example. No Rust test was ignored.

On Linux arm64 with Btrfs, the address sanitizer run at `ced5a53`
verified 1,889 source entries against the commit. All 520 Rust and
18 C++ tests passed. The linkage checks and managed profile example
passed without an address or leak report. The Linux and macOS totals
include different platform cases.

## Retained pieces and new choices

2026-12-28, baseline `9f3f4d8`. T05, T09, T11. After shortening a
verified file, [choosing it again](../../crates/ito-profile/src/coordinator/tests/reselection.rs)
left the prior version confirmed and close timed out. At `c96950d`
the paused writer confirmed the new version and reported the piece
missing on resume. Removal and closing while paused both completed.
[Driver contracts](../../tests/contracts/libtorrent/reselection/unreadable.rs)
also verified a later piece, repaired the first one and stopped before
the reply without letting a late observation change the result.

An isolated native probe moved or hard-linked the first payload after
reset and priority assignment. Both reads returned Unauthorized.
Even after restoration, both baseline stops exceeded twenty seconds.
At `cc31071` both changes passed with confirmation and with earlier
removal. Each issued one reset, one priority change and one native
recheck of the second piece alone. A [busy read](../../drivers/ito-libtorrent/src/disk/tests/reselection/failures.rs)
at `0872e3b` failed the operation. At `de22e38` two busy reads kept
the candidate fenced until a successful read, with no further write.
An Unavailable read followed by a Busy pin audit still consumed the
candidate without credit. A fresh download can be necessary.

After a denied write, [selecting only the survivor](../../crates/ito-profile/src/playback/tests/transfer/interruption.rs)
stalled at the baseline for both a deleted and a replaced file.
At `22d78ba` the successor verified the survivor on the same profile.
A requested pause held until resume. Removal preserved the replacement.

T10. An isolated profile filled eight sessions, lost one payload per
task during a write and requested the surviving files. The baseline
handed off none within twelve seconds. A ninth task reported Capacity.
At `cc31071` all eight changed execution and the ninth received a
sample, both normally and with exit proof support disabled. A Busy
response required retrying the same request. Receipts replayed, all
claims matched and the missing files stayed absent after handoff.

With a healthy disk worker and a deferred checkpoint, [returning a
file](../../crates/ito-profile/src/coordinator/tests/root.rs) still left Files
after ten seconds at `22d78ba`. At `0872e3b` the original writer recovered
before the next sample with its serial unchanged. The [owner audit](../../tests/contracts/libtorrent/reselection/audit.rs)
denied a missing or replaced payload and issued no transfer.

## Eighth review checks

At `cc31071` the 23 control, reselection and stop contracts passed.
Eight focused profile tests passed both normally and with exit proof
support disabled. The macOS default run passed 1,358 Rust tests with
one Windows-only Python skip. Each native build, debug and release,
passed 497 Rust tests, 18 C++ tests, linkage and the offline example.
On Linux arm64 Btrfs the sanitizer build verified 1,891 source entries.
All 529 Rust and 18 C++ tests, linkage and the example passed without
an address or leak report. No Rust case was ignored on either platform.

## Scope

The volume stayed mounted. The [ejection guidance](../../docs/design/running-and-shutdown.md#磁盘被强制弹出)
uses the supplied report and the existing sync and admission rules.
These checks do not demonstrate recovery of invalid handles or a missing
exit proof. No public tracker, remote volume or physical eject was used.
Cross-target Clippy passed for the [eight MSVC packages](managed-profile-retirement.md)
without linking SQLite C. No Windows, Intel Mac, Linux x86-64 or
Android execution was performed.
