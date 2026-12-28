# Pending file audits in a live profile

2026-12-28. Follow-up to the [native ticket checks](managed-profile-recheck-tickets.md)
for T05, T09 and T11. The final implementation is `05f21f8`. The
[decision](../decisions/retire-changed-paths.md) explains when an audit can wait.
For admission and ordinary download requests, see the
[startup and download checks](managed-profile-downloads.md).

## Real files and original sessions

The macOS arm64 probes used separate processes, local debug builds
and real libtorrent without peers. Each profile had two verified
4 MiB pieces. At a selected operation, apply one of these conditions.

- Fill the child process's remaining descriptor slots under a limit
  of 256 for 300 ms.
- Move the registered output directory and create an empty private
  directory in its place for 300 ms or three seconds.
- While the original lock is held, substitute a different file with
  identical lock bytes for 300 ms or three seconds.

Keep the real result of each operation. Restore the original object
or free the descriptors. Check the payload bytes, piece possession,
control result, two closes and reopening within the original process.
Run in equal groups with and without the process lock's exit proof
capability. Only that capability changed in the second build.

| Revision | Descriptor limit | Empty directory | Copied lock | Intact |
|---|---|---|---|---|
| `77d1ab6` | 10 blocked | 12 blocked, 2 lost candidates | Not run | 2 passed |
| `09a222b` | 10 blocked, 4 passed | 18 blocked, 2 lost candidates, 2 passed | 14 blocked, 2 lost candidates | 2 passed |
| `05f21f8` | 22 passed | 36 passed | 16 passed | 2 passed |

Blocked means the process could not reopen the profile. In the
lost-candidate cases, the check counted neither piece after a prolonged
interruption during a retained read. The bytes remained intact.
The sets grow across revisions. All earlier inputs were repeated on
the final build. The counts describe these controlled interruptions only.

All 76 final cases closed cleanly twice and reopened. Of these,
50 choices reached verification with both pieces, 16 resumed checks
reported AllVerified and 32 removals released their claims. A single
case can cover several outcomes. Twelve closes started while the
condition was still present and completed after it cleared. Two more
started with a zero deadline and returned TimedOut before a clean retry.

Separately, four short interruptions targeted a pause or removal
in each proof mode. The descriptor shortage lasted 51–58 ms.
Each produced Busy before the original operation completed. All
four profiles closed cleanly twice and reopened.

## Deterministic checks

The [adapter cases](../../adapters/ito-fs/tests/pending_audits.rs)
cover a busy lease open, an empty replacement and a copied lock.
All failed before `499011d`. Each also checks a consuming close.
The [selection fixture](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests.rs)
had ten failures and 15 passes on the previous delivery. All 25
passed after `734eb5f`, including a serial and nine parallel repeats.
The [control contracts](../../tests/contracts/libtorrent/control/outage.rs)
check both restoration and removal after a grant.

Three profile cases still failed at `734eb5f`. Replacing the root
[before the grant](../../crates/ito-profile/src/coordinator/tests/selection.rs)
could end the session. [Direct close](../../crates/ito-profile/src/coordinator/tests/root.rs)
and [release after stop](../../crates/ito-profile/src/coordinator/tests/root/removal.rs)
could both return a final refusal. All three passed at `05f21f8` in
both proof modes. The [pinning contract](../../tests/contracts/selection/rejection/pinning.rs)
also changes the root between admission and the first pin. No extra
event, new grant or rejection was observed. The original choice
was sent once after restoration.

Four additional runs extended direct close and the interruption
before the grant through reopening in the same process. The task
kept its control version and confirmed selection. A fresh completion
sample was available and the second profile closed cleanly.

## Scope and limits

The implementation commits built independently. On the final code
33 focused profile cases passed in each proof mode, along with 25
native control, reselection and stop contracts. Clippy checked both
measurement targets and eight Windows MSVC packages. The cross-target
check omitted SQLite C linking.

On macOS arm64, the default checks passed 1,370 Rust cases and all
37 migration checksums. One Windows-only Python test of protected
directory creation was skipped. Native debug and release each passed 544 Rust and
18 C++ cases. These included 128 driver and 78 profile cases, 195
libtorrent contracts and 37 peer tests. Both retained all 525 prior
Rust cases and exercised the 19 additions. The offline example,
compile command and static linkage checks passed.

On Linux arm64 with Btrfs the native address sanitizer run passed
576 Rust and 18 C++ cases. All 557 earlier Rust cases remained.
No address or leak report. The same source passed 52 separate
default tests covering three pending audits, 47 root cases and
two replacement contracts. All three native runs included the
same 47 targeted driver, control and profile cases. No Rust test
was ignored.

The original handles stayed valid. Acquiring a new lock still requires
the correct original record. No physical unmount, forced disk eject,
network volume, Windows runtime, Intel Mac, Linux x86-64 or Android
was tested. Simulating the missing exit proof covers only that decision.
