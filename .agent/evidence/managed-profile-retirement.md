# Managed retirement and private tracker failures

2026-12-27, macOS arm64. The [previous runs](managed-profile-recovery.md)
ended before these changes. The fifth review started at `ffb0914`.

## Pause while the root is away

T01, T05, T11. With the selected writer running and a checkpoint present,
[move the output root](../../crates/ito-profile/src/coordinator/tests/root.rs).
Accept a pause, wait for Files and verify that the writer has not observed it.
Closing immediately after return and starting close before return both ended
in NotReady on the old code. Another close returned the same error and
opening again in the same process returned Busy.

At `8605980` both closed cleanly, including the retry after TimedOut.
The replacement retained the pause, version, receipt and choice without
a serial. A resume reached a new checkpoint. Independent native probes
ran both cases, an acknowledged pause and two resume controls. All five
passed with process exit proof and all five in an isolated copy reporting
no support for that proof. Both sets verified the bytes of the first
16 KiB piece and refused an unverified second piece.

The [controlled drain](../../tests/contracts/selection/checkpoint/shutdown/retirement/unsent.rs)
first found StalePlan when resuming during a busy drain. Preserving the
pause at flush time fixed it with and without a prior periodic sample.
A wrong binding during close still failed. Retrying with the original
writer needed no second flush. A changed path after flush required
independent driver confirmation before custody could move.

## Changed names

T05, T11. At `0a3b000`, a [copy, extra link, replaced boundary or new task directory](../../tests/contracts/libtorrent/profile/deletion/changed.rs)
allowed removal, pause then removal, and close then reopen and removal.
Originally the first two changes failed closure with Unauthorized, the
others left the pause blocked. Without the new admission probe, the latter
two repeatedly tried to start a session after reopening. Now neither gets
an attempt. A changed payload refuses its selection on the new binding.

- In an isolated copy with exit proof disabled, all four groups passed
  the pause and reopen checks. Four direct removals preserved file bytes,
  identities and link counts across receipt replay. Three negative controls
  kept both claims when the output root was absent or replaced or the
  group lease was replaced. Restoring the missing original allowed release.
- For each of those four path changes after capture,
  [ordinary closure](../../tests/contracts/libtorrent/checkpoint/shutdown.rs)
  and ordinary join refused the result. Only explicit unsealed retirement
  accepted the original binding. It never returned a normal shutdown receipt.
- A [denied boundary write](../../tests/contracts/libtorrent/network/availability.rs)
  retained the file error through link repair. The old test timed out waiting
  for a generic native failure. That failure remained reproducible with an
  invalid lease. In both cases five policy turns observed a single withdrawal.

## Private sites

T09. At `21ad92c`, an [empty complete answer](../../tests/contracts/selection/discovery/private.rs)
reported the active slot to the driver. Two misses did not. The
[SOCKS5 fixture](../../adapters/ito-tracker/src/http/proxy/tests/loopback/tls.rs)
distinguished complete IPv4 host-unreachable and connection-refused replies
from local failures. [Truncated replies](../../adapters/ito-tracker/src/http/proxy/tests.rs)
did not establish a destination failure.

An independent probe used the real credential adapter with memory keys, SQLite,
the tracker client and the driver's slot selection logic. The resolver supplied
synthetic results. Transport withdrawal and the empty roster were simulated.
At the baseline four complete empty answers all kept the first slot. After
the fix, one empty set allowed withdrawal. Neither the first switch request
nor a retry on the old grant queried the backup. A new grant reached the
second slot. Four cache misses caused zero withdrawals. No public site,
successful HTTPS exchange or real peer teardown was involved.

## Checks

The ordinary macOS run passed 1,352 Rust cases with no failures or ignored
tests. One Python case required Windows. At `0a3b000` both native debug
and release passed 18 bridge tests, 455 Rust cases, static linkage checks
and the offline managed profile example. Ten consecutive native debug
runs of the two root-return cases, four changed-path fixtures and two
disk-failure tests passed 80/80.

Cross-target Clippy passed for MSVC x86-64 on the domain, ports, engine,
runtime, files, SQLite, Windows trust and tracker packages. This omitted
the SQLite C link. Disabling process exit proof on this Mac does not verify
file or lock semantics on another OS. No Windows, Linux, Intel Mac or
Android execution or performance measurement is claimed for this range.
