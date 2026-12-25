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
