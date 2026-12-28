# CPU cost of the host loop

How the host waits decides most of the CPU cost at low rates. Diagnostics from 2026-12-24, merged as
`b789e5b` and `92b126c`.

| Host loop | 10 Mbit/s emulated WAN, CPU s/GiB | Local duplex at 16 MiB/s, CPU s/GiB |
|---|---:|---:|
| Calls `pump` without pausing | 584.38, 585.66 | 36.05 |
| Driver owner thread alone | 12.29, 7.86 | 2.60 |
| Waits on `TransferWaiter` | 11.19 | 2.85 |
| Bare driver | 12.19 | |

Two values are two separate sessions. A session covers only 17 or 18 pieces, so differences between the lower
three rows mean nothing.

The WAN numbers come from a Linux virtual machine, the duplex numbers from macOS on an M5 Pro.

- Waiting costs latency: playback p95 under load was 3.72 ms with the waiter and 1.72 ms when spinning.
- The wait is bounded to 25 ms. A wakeup is a hint only, observe again afterwards.
- Reusing a readback for 1 ms made calls cheaper but more frequent, total CPU stayed the same. Waiting 200 µs on
  a playback alert did not lower its p95. Both were dropped.

Decision: [hosts-wait](../decisions/hosts-wait.md). Code:
[waiter.rs](../../drivers/ito-libtorrent/src/backend/transfer/waiter.rs).

## Managed profile

2026-12-27, release working tree based on `111e8b3`. The
[capacity diagnostics](../../docs/guides/profile-measurements.md) use independent process
counters. Neither measurement is a formal throughput comparison.

On macOS arm64, before the control read change, `./tools/check.sh network capacity --profile idle` measured one creation
and ten reopens per task count, in the same child process per group. Every selected
task had a checkpoint and waited for network confirmation. Each two-second interval
used less than 5% of one core. After all 22 closes and releases, each process returned
to its original one thread, three numeric descriptors and no sockets.

| Idle tasks | Threads | Numeric descriptors | Sockets | CPU median | CPU maximum |
|---|---:|---:|---:|---:|---:|
| 1 | 12 | 32 | 0 | 0.220% | 0.255% |
| 8 | 47 | 102 | 0 | 1.235% | 1.405% |

In the isolated arm64 Linux VM, `./tools/check.sh network capacity --profile download`
ran four pairs with alternating order per implementation. [The sender](../../bench/network/capacity/workload.py)
served 128 MiB at 16 MiB/s in each run. Both candidates verified all pieces and the external
observer checked the entire persisted file. The interval runs from the first block request
to verified completion, excluding setup and shutdown. Values are medians.

| Host | CPU s/GiB | Process write bytes/GiB | Bytes/s |
|---|---:|---:|---:|
| [Manual](../../bench/network/capacity/profile/download/manual.rs), first run | 8.40 | 1,074,069,504 | 15,408,760 |
| Managed, separate task and control reads | 9.28 | 1,074,069,504 | 15,699,764 |
| Manual, second run | 8.40 | 1,074,069,504 | 15,442,787 |
| Managed, [one control snapshot](../../crates/ito-profile/src/session/turn.rs) | 8.32 | 1,074,003,968 | 15,686,654 |

The first ratio of 1.105 exceeded the 1.05 diagnostic threshold and prompted investigation
of repeated reads during a transfer. After the change the median ratio was 0.990.
The two runs used 2 GiB of payload in total. These short VM runs cannot establish
performance on physical devices or isolate the effect of concurrent branch changes.
