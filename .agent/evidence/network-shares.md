# Managed network shares

2026-12-30 UTC. Compare one running writer before changing the fixed divisor
and after [versioning its replacement](../decisions/network-budget-shares.md).
All checks here use controlled sources. No internet traffic or real device.

## One download

Linux arm64 virtual machine, Btrfs, uv Python 3.11.16, Rust 1.99.1,
libtorrent 2.0.16. Clean release builds in the same isolated environment,
only loopback, no other builds during measurement. Run
`./tools/check.sh network capacity --profile shares` on each revision.

[One paced peer](../../bench/network/capacity/workload.py) supplied 16 MiB/s.
One managed task, 16 connections, 8 MiB/s upload, 32 MiB v1 file, 1 MiB pieces.
Alternate 8 and 512 MiB/s download limits in ABBA order twice on each build.
Measure first request to observed completion including the seal. Reject a repeated
block and check all file bytes again after close. All 16 paired trials passed.
Including eight further trials on an intermediate build, logical payload was
768 MiB within a 1 GiB allowance excluding builds and metadata.

| Revision | Divisor | Median at 8 MiB/s, B/s | Median at 512 MiB/s, B/s |
|---|---|---:|---:|
| `bf47fa9a` | 8 | 1,027,605 | 13,218,772 |
| `127429de` | 1 | 7,403,693 | 13,225,983 |

Before implementation the gate required a median below 4 MiB/s at the
low limit and above 8 MiB/s at the high limit. Both held. With one share
the four low-limit results ranged from 7.039 to 7.062 MiB/s. The short files
include rate startup and observation delay. These measurements do not bound
instantaneous payload rates, public throughput or concurrent full-load cost.

## Grants and recovery

At `127429de`, macOS arm64 native debug, offline.

- [Managed membership](../../crates/ito-profile/src/session/network/tests/membership.rs)
  read the live allocations for 1, 2, 3, 2, 1, 2, 3, 2 writers. Pause, revoke,
  restore, resume and remove preserved the total of 12 connections and
  98,304 / 24,576 B/s. A timed-out shutdown retained the second writer's
  share. After clean reopen both replacement bindings needed confirmation.
  A completed idle picker and a TCP-only registration excluded from the
  requested tracker route stayed closed. Under an explicit transport-only
  policy one connection could fund only the first of two registrations.
  Raising the total to two installed one connection and 4,096 B/s on each.
  Switching to tracker discovery withdrew bare TCP before activation.
- [A retained continuous goal](../../crates/ito-profile/src/session/network/tests/sharing.rs)
  opened the replacement's upload gate after verifying a byte offline.
  Tracker-capable registrations had no endpoints, no peers and no uploads.
- [Two native sessions](../../tests/contracts/libtorrent/network/trackers/shares.rs)
  under 8 connections and 65,536 / 8,192 B/s. At contraction commit the
  reservation halved before physical limits fell. Even after the send,
  withholding its answer kept the new writer closed. One inspection, no
  resend. Reverse withdrawal followed the same barrier. One writer clamped
  at 16 connections and 1,431,655,764 B/s per direction. Two repeated
  attempts at a second indivisible grant made no sends. Changing between
  two tracker protocols returned the sole connection before reallocation.
- [Four process kills](../../tests/faults/network/shares.rs) across two
  histories. Kill an issuer after commit during contraction or activation,
  then again during withdrawal. The missing original writer held the barrier
  even with no reservation row. Old, missing and repeated answers could
  not widen a grant. These use simulated readback and actual storage.
- [Controlled timing](../../crates/ito-profile/src/profile/network/tests.rs)
  separated 999 ms from 1 s and checked one new version per changed count.
  An intervening close and reopen with equal host settings failed reconciliation.
  Replay with the exact committed version succeeded without a new version.

## Reconnection

At `127429de` in the same isolated Linux environment,
`./tools/check.sh network wan --release --unshaped` passed 25 of 25 tests.
Across [ten connections](../../tests/contracts/libtorrent_peer/wan/managed.rs)
each requested and received all twelve remaining blocks once, never the four
already verified. The third reopen included four cancels. No repeat requests
or replacement replies in this run. No injected latency or loss shaping.

## Optional rates

2027-01-01, macOS arm64, debug changes from `2034f30d`. The original domain
test failed with E0599 for the default and E0308 for independent rates.
[Storage](../../adapters/ito-sqlite/src/network/tests/encoding.rs) rejected
the new rate encoding with CHECK 275. An old native library still passed
the ABI check. The native contract reported a rate change failure.

- 26 domain and 23 engine network tests passed. The smallest **finite**
  bound limits the divisor. In either direction a finite task request
  still fits the verified session range on an unlimited route.
- 50 network contracts and five restart tests passed. [Policy kills](../../adapters/ito-sqlite/src/network/tests/interruption.rs)
  on either side of the transaction leave the original finite pair or
  the new divisor and the one finite direction together. Open twice.
  [Prior stores](../../adapters/ito-sqlite/src/open/tests/upgrades/v13/network.rs)
  cannot turn an invalid number into a new unlimited grant.
- The [managed test](../../crates/ito-profile/src/session/network/tests/membership/rates.rs)
  verified both physical grants at each change, including one capped
  task and one uncapped task. Nine conversion tests passed in that build.
  These tasks had no tracker addresses. The checks observe budgets,
  writer identity and agreement with the driver, without timing a download.
- Six [native](../../tests/contracts/libtorrent/network.rs) and [restart cases](../../tests/faults/network/physical.rs)
  passed. Kill the issuer after physical preparation and activation with
  either or both directions unlimited. A surviving driver must receive
  one inspection and no repeat send. Seven [managed cuts](../../tests/faults/profile/network.rs)
  each require explicit confirmation on two subsequent opens.

## Desktop connections and recovery

2027-01-01, macOS arm64 debug with libtorrent 2.0.16. First failures
included no default, a 200-connection rejection, acceptance of ABI 26,
a missing reduction field and 16 for the requested total of 500.

- [Two running writers](../../crates/ito-profile/src/session/network/tests/membership/rates.rs)
  kept registration across a task ceiling of 200, totals of 99 then 500 and clearing the ceiling.
  The [contract](../../tests/contracts/libtorrent/network/trackers/shares/task.rs) withheld withdrawal proof.
  Inspection permitted the next grant. A stale receipt could not restore the old one.
- An isolated [child](../../crates/ito-profile/src/coordinator/tests/root/descriptors/budget.rs)
  at 256 slots reduced 500 to 16. It held one descriptor per funded peer through
  opening eight selected files, reading back two connections per writer, pause,
  removal, shutdown, reopen and a second shutdown. Peer descriptors were simulated.
  A 32-file selection initially left capacity unchanged. [Pins](../../tests/platform/roots/payloads.rs)
  now count across roots during reads, pause and replacement until drop or cancellation.
- A [refused group](../../crates/ito-profile/src/coordinator/tests/root/descriptors/pressure.rs)
  of 32 files with eight live pins left 16 connections unchanged between samples.
  At 256 slots macOS and Linux retained writer demand through explicit confirmation
  and reader demand through the automatic batch. Retries and recovery passed.
- [Version 16](../../adapters/ito-sqlite/src/open/tests/fixtures/v16_connections.sql)
  requested 500 with rates 65,536 and 8,192. Its closed preparation was
  first decoded as current. A damaged last sequence had the same effect
  on a warm read. The [cutover](../../adapters/ito-sqlite/src/network/cutover.rs)
  now checks its digest on every lookup. The [upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/v16/network.rs)
  retains 16 as evidence only. Both old writers must retire before
  fresh allocation. Old pending overlap and published rows never grant.
  [Three WAL and delivery cuts](../../adapters/ito-sqlite/src/network/session/tests/connections/interruption.rs)
  use simulated replies. [Separate kills](../../tests/faults/network/physical.rs)
  keep a real driver alive while terminating its issuer.
- A second page displaced an admitted candidate. Readback of two batches
  now covers 200 retry entries. An overfull sample also returned a prefix.
  [ABI 27](../../native/ito-lt-sys/include/ito_lt.h) checks 200 rows,
  rejecting 201 on either side. Native torrent, transport and C consumer
  contracts passed under the inherited limit and under 256.
- On isolated Linux arm64, the [managed listener](../../tests/contracts/libtorrent_peer/wan/managed/listening/capacity.rs)
  accepted 200 distinct inbound TCP handshakes in one profile. The 201st
  got no handshake. Both samples matched all 200 endpoints, followed by
  shutdown and EOF. The debug case took 0.73 s. The WAN report rejects
  missing or duplicate evidence. In four separate release pairs at 32 MiB
  per download, an 8 MiB/s ceiling gave 7.03 MiB/s and a high ceiling
  gave 12.60 MiB/s. [The comparison](session-connections.md) uses 16 and 100.
- Refresh during publication initially held the configuration lock until
  another caller returned Busy. The [forced overlap](../../crates/ito-profile/src/profile/network/tests.rs)
  timed out with the old blocking read. A coordinator that cannot read
  publication now releases configuration for a retry before any write.
