# Startup and download interruptions

2026-12-28. Compare `493f5fd` with `ca2cd6d` for T05, T09 and T11.
These checks extend the [lease audits](managed-profile-lease-audits.md)
to the first native load, ordinary transfers and a pause awaiting its
original flush. The [retirement decision](../decisions/retire-changed-paths.md)
explains the evidence required before another writer can take over.

## Original process and real files

On macOS arm64, start a debug profile in an isolated process with a
limit of 256 descriptors. At the chosen operation, exhaust its remaining
descriptors or move the registered root. For replacement cases create
a private empty directory in its place. Keep the actual operation's
result. Release the descriptors or remove the empty directory and
return the original root. Check its identity and verify that the
replacement received no files.

At `493f5fd`, all eight descriptor shortages at load led to a failed
creation and a timed out close. Both shortages at the first flush
ended with an unmatched binding. Of twelve interrupted transfers,
ten could not close or reopen in the same process. The two successful
cases replaced the root during a flush that already reported Unavailable.
These counts apply only to the chosen operations and timings.

At `ca2cd6d`, 38 cases ran with normal process exit proof and 38 with
only the process lock's support check disabled. The second build tests
the decision made without proof. It does not emulate another platform.

| Operation | No descriptor | Empty replacement | Absent root | Intact | Total |
|---|---:|---:|---:|---:|---:|
| Load and first flush | 16 | 4 | 4 | 4 | 28 |
| Before pause and during its flush | 4 | 4 | 4 | 0 | 12 |
| Ordinary write, read and flush | 12 | 12 | 6 | 6 | 36 |

- At load and first flush, hold the shortage for 100, 300, 600 or
  2,500 ms. All eight affected loads succeeded while an independent
  working directory lookup failed with EMFILE. The native admission
  [test](../../native/ito-lt-sys/tests/admission.rs) also unlinks a
  child's empty working directory after reserving a slot.
- During a 1,300 ms pause wait, every case eventually reported Files
  while the original writer was still unpaused. A missing blocker
  before the next observation gave no evidence of a completed pause.
  The [profile tests](../../crates/ito-profile/src/coordinator/tests/root/descriptors.rs)
  also passed with an inherited limit of 128.
- Submit two 16 KiB pieces offline. Interrupt a write, read or flush
  during the second submission. Hold the condition for
  1,300 ms or 2,500 ms. All 30 interrupted transfers handed off with
  the first piece verified. Only the ten refused writes needed the
  second piece again. All 36 transfers verified both files byte for byte
  under the same manifest.

All 76 cases confirmed a later pause and resume. In 38 cases removal
released the claim. The other 38 went straight to close. Every profile
closed cleanly twice, reopened in the original process and closed again.

## Local peer

Separately, use the [gated seed](../../tests/contracts/libtorrent_peer/transfer.rs)
over loopback and wait for one verified 16 KiB piece. Exhaust descriptors
or replace the root before making the remaining pieces available.
Keep the condition for at least 1,250 ms after the first refusal.

At `493f5fd` the first error was Busy or Unauthorized. The second and
later observations reported a generic native failure. At `ca2cd6d`
all three observations reported Unavailable. The original pins could
only verify after the condition cleared. Both tests checked the first
piece again, stopped the writer, released the claim and joined the owner.
Repeating the pair on v1, v2 and hybrid layouts gave six passes. The
measured wait after refusal ranged from 1,252 to 1,279 ms.
The [route contract](../../tests/contracts/libtorrent/network/availability.rs)
also checks that repairing the link count cannot activate a failed worker.

## Independent stop and shutdown

The [ordinary requests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary.rs)
use real native tickets and a test writer. Seven new cases failed at
`493f5fd`. The owner drain and the first synchronous observation now
agree on the interruption, including before any payload is installed.
When a denied write is followed by an uncertain sync, shutdown cannot
return an unsealed retirement receipt.

The [paused recheck](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/retry.rs)
also reached its eighth member denial just before the lease audit
reported Busy or Unavailable. In each case a new stop waited for the
original lease, returned three closed children and left the earlier
selection unanswered. The denied request was never retried after
exhausting the allowance.

## Full checks

The final code archive passed 36 focused profile tests in each proof
mode. All 25 control, reselection and stop contract cases passed.

The default checks passed both workspaces, including all 1,370 Rust
tests from the previous run and all 37 migration checksums. One Python
test for a Windows protected directory was skipped on macOS.

On macOS arm64 both native debug and release runs passed 562 Rust
tests and 18 C++ tests each. Both include all 544 previous Rust cases
and 18 new ones. The new cases cover one native admission, twelve
ordinary requests, two late recheck audits and three profile waits.
Each run verified the native build inputs, static linkage and the
managed profile example. The two native network benches passed Clippy.

On Linux arm64 with Btrfs, the native address sanitizer run passed
594 Rust tests and 18 C++ tests. It included all 576 previous Rust
cases and the same 18 additions. A further 52 regular cases covered
pending audits, root handling and replacement during file acquisition.
No address or leak sanitizer report appeared.

The eight supported MSVC packages passed cross-target Clippy with
warnings denied. This check did not link Windows SQLite or run Windows
binaries. No physical disk removal, process kill during these probes,
network share or public tracker was involved.

## Reservation before dispatch

2026-12-28. Compare `09691aa` with `025f8b3` for T05, T10 and T11.
On macOS arm64 limit the child to 256 descriptors. Constrain only
[reservation](../../native/ito-lt-sys/tests/admission.rs), then load
and inspect. Run six children per build, budget and API. Both local
and tracker workers refused at two free descriptors and worked at
four and 16. At three, all 12 old workers failed inspection and all
12 new ones refused reservation. All eight slots remained reusable.

With three free descriptors, [eight starts](../../crates/ito-profile/src/coordinator/tests/root/descriptors.rs)
left an unanswered creation after 45 seconds on the old bridge.
Ten runs on the new bridge confirmed every choice on the first
attempt, released all tasks and reopened in the same process.
Starting with 24 free descriptors and holding seven reservations
also reproduced the failure. The new bridge refused the eighth
before dispatch and all eight later completed.

At `da85aa2` a close between registration return and join failed
in four cases with two or three descriptors free, with and without
removal. At `025f8b3` all four closed and reopened, also with process
proof support disabled in a copy. A [full native table](../../crates/ito-profile/src/coordinator/slots/tests/registration.rs)
also allowed shutdown. An unanswered grant without exit proof still
prevented certification.

After a [selection grant](../../crates/ito-profile/src/playback/tests/transfer/selection.rs)
an empty replacement root now produced Files during inspection.
Returning the original confirmed the pending choice on the paused
writer with the same receipt and claim.

At `025f8b3` the default gate passed 1,370 Rust tests. Both macOS
arm64 native modes passed 567 each and Linux arm64 Btrfs passed 597
under ASan. Each passed 18 CTest cases. Isolated Linux WAN passed
24 unshaped contracts and 12 HTTPS cases without external traffic.
