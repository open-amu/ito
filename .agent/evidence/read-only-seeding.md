# One read-only session beside eight downloads

2026-12-31, `4a39e137`, macOS arm64, optimized build, Python 3.11.16,
Rust 1.99.1. [Procedure and decision rule](../../docs/guides/profile-measurements.md#只读做种实验)
set before running. No other build or test during either experiment.
No cache purge. A relative diagnostic, outside the release baseline.

## Setup and failure probes

At `9c71819a` the single-storage fixture refused storage 1 of 100. No
`probe_seed_session` target or `seed-session` experiment. The new POSIX
probe uses the same compiled library, upload marker and piece verifier
as the bridge. No session from this probe enters a product process.

- The gated test held 100 reads at once. Exactly 32 buffers were
  available and 68 more requests waited. Admission refused the 201st
  queued read. Writes, substitutions and incomplete proofs failed.
- An earlier implementation reported removal while a failed callback
  was running or a successful callback had released its holder early.
  Both failed on macOS. The cancellation test failed on Linux too.
  Keep the shared credit until both have returned.
- A generic refusal passed for damage. Require the hash failure on
  an unrequested block, missing file on open, neither for cancellation.
  Duplicate EOF raised KeyError in the second observer. Require the
  exact retiring connection through the final byte.
- The checker admitted a duplicated result, first delivery in 100 ns,
  overlapping timestamps and a physically impossible block interval.
  A stalled source allowed another send at 93,750,000 ns instead of
  101,562,500. Start a fresh interval after each drain.
- Linux first failed to resolve `ito_native_v2_leaf`. Attach the leaf to
  the experiment disk after its dependency on the bridge. Verified
  all 242 native compile commands and both static consumers' builds.

## Isolation

`./tools/check.sh network seed-session isolation`. One 32 KiB v1 piece
per public topic. Plain outgoing TCP to one local port, a grant of 100
peers, 100 unchokes, 8 MiB/s, no default extensions. One session in
the [reserved role](../decisions/session-slots.md). All 100 receivers
requested a block before any file opened for the gated wave.
The first through last replies were 3.44 ms apart.

| Stage | Threads | Descriptors | Sockets | Resident KiB |
|---|---:|---:|---:|---:|
| Initial | 1 | 3 | 0 | 5,072 |
| One live sender | 3 | 8 | 2 | 6,800 |
| 100 senders | 3 | 107 | 101 | 9,280 |
| Joined | 1 | 3 | 0 | 9,968 |

One open payload at peak. Removing a gated torrent settled its request
without data. A new generation immediately served both blocks. Changing
a byte in the second block denied a repeat of the first. Moving the file
away blocked only that topic. No received piece on either rejected
connection through EOF. All 99 siblings delivered after each failure.
Final live generations had 497 checks and 497 deliveries. Separate
cuts killed the owner or shut it down with all 100 requests gated.
Files and metadata matched at reopen and exit. Resident allocations
can survive shutdown. No long-run memory claim.

## Interleaved comparison

`./tools/check.sh network seed-session paired`, ten AB and BA pairs,
2,560 MiB downloaded. Each arm prepared 3.125 MiB of seed payload.
Eight sources each paced at 2 MiB/s, eight 16 MiB files with 256 KiB
pieces. The native start callback released 100 already pending seed
requests only after all eight first reads and eight source requests.
First delivery preceded the earliest first playback result and rounds
continued past completion. 461 complete waves of 100 during the
common window, 1,060,044,800 bytes uploaded including boundary waves.
All 160 files and 640 reads verified. Every source byte matched its native receipt.
Control and mixed arms cancelled 7,359 and 7,211 requests, reissued
7,341 and 7,191, with zero extra payload.

| Per arm | Off p50 / p95 | On p50 / p95 |
|---|---:|---:|
| Verified B/s | 10,868,598 / 11,687,094 | 10,894,730 / 12,684,856 |
| First read ms | 194.38 / 1,058.44 | 189.41 / 1,050.62 |
| Seek ms | 578.55 / 1,130.50 | 584.17 / 1,115.21 |
| Process CPU s/GiB downloaded | 32.98 / 34.14 | 36.66 / 37.31 |
| Logical write bytes | 134,301,696 / 134,492,160 | 134,297,600 / 134,373,376 |
| Disk write bytes | 134,217,728 / 142,344,192 | 134,217,728 / 139,870,208 |

Counters cover the candidate, including final file readback. Both
medians for disk writes were 1 GiB/GiB downloaded. Kernel writeback
may leave the measurement window. CPU includes the extra upload work.
For each wait, use the within-arm p95 in the paired ratios. First read
has eight samples per arm, so that p95 is the maximum.

| On/off | Paired median | Ranks 2–9 | Pooled |
|---|---:|---:|---:|
| Speed | 1.0022 | 0.9334–1.0893 | 1.0024 |
| First read | 0.9881 | 0.9776–1.0009 | 0.9926 |
| Seek | 0.9980 | 0.9796–1.0123 | 0.9865 |

The interval for speed crosses 0.95. [Keep the session off](../decisions/read-only-seeding.md).
No rerun. No public traffic, private torrents, v2 seed transfers,
cold cache, mobile or managed file handoff. No B05 result.
SHA-256 of the ordered pairs as emitted by the supervisor:
`7c92102bf58913cef4e8c3656e915f3d5c50fe0efb13dd57b216a14898e0d495`.

## Linux shutdown observation

Isolated Linux arm64 Btrfs release at `4a39e137`. The disk CTest
passed. The isolation test reported extra threads immediately after
shutdown. With just one active sender, three of four joins still had
one or two procfs entries after return. All had flags 4,194,380
versus 4,194,368 before join. The extra bits include
[PF_EXITING](https://github.com/torvalds/linux/blob/v6.12/include/linux/sched.h#L1562).
In the [exit sequence](https://github.com/torvalds/linux/blob/v6.12/kernel/exit.c#L872),
[clearing the child ID and waking a join](https://github.com/torvalds/linux/blob/v6.12/kernel/fork.c#L1523-L1533)
precedes removal of the task. In one observation both extra entries
vanished within the same 701 microsecond sample.

At `07064dec` reject any live worker immediately after join and require
each exiting task to actually disappear within the original deadline.
A missing leader or surviving thread fails. 34 supervisor tests passed
on both hosts. Linux isolation then passed with three threads for
one and 100 senders, one payload open at peak, 32 buffers, 100 queued,
no remaining sockets, three descriptors and a single thread at exit.
The second run changed only the shutdown observation. No paired timing
on the virtual machine.

## Probe checks after review

At db00bb73 require the eight experiment units in the macOS and Linux
compile list, and the exact enabled disk test in CTest. Previously
the checks accepted missing units and an absent, disabled, repeated
or redirected test. A paired trial with seven or nine download places
also reached the builder. Refuse it before building and check again
in the executable. Isolation uses no downloads. 52 macOS arm64 Python
checks passed for compilation, native contracts and network commands.
