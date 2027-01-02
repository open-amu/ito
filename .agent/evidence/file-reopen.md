# File identity renewal on small payloads

On 2026-12-31, run at `03fd9bb1` on `4f63b911`, macOS 27.3.1 arm64,
APFS, Rust 1.99.1, Python 3.11.16, release. Use
`./tools/check.sh file-reopen --run`. The [method](../../docs/guides/profile-measurements.md#小文件的身份核对)
and [decision](../decisions/file-reopen.md) keep the real production
checks in both arms. No network, no cache purge, no unrelated build
or test work during the run.

Ten AB/BA pairs per size, alternating which arm came first. Each
child used a fresh private root, one exclusive writer and disjoint
128-file batches (last 80 for 2,000 files). One subdirectory per batch.
Two 16 KiB blocks per file. Require the original saved name, stamp,
ID, single-link and length checks. Read back every byte on fresh pins.
No timing-based exclusion. All 40 arms completed in 416 s including
build and teardown. Raw JSONL SHA-256
`2b9666e8c3373b6087b1fceadb0c3a222d20ac02b065efdd84ed40d8bd835de6`.

## Second positional write

Microseconds. Pooled p50 and p95 are nearest ranks. Differences and
ratios use each pair's two run medians. The interval inverts the sign
test (97.85% coverage for ten pairs).

| Files | Normal p50 / p95 | Forced audit p50 / p95 | Median extra | Median ratio | Interval |
|---|---:|---:|---:|---:|---:|
| 256 | 4.292 / 7.292 | 134.541 / 171.042 | 130.031 | 31.02 | 29.95–32.75 |
| 2,000 | 4.209 / 6.958 | 135.792 / 177.292 | 131.396 | 32.13 | 31.60–32.42 |

The first write must audit in both arms. Its p50 was 140.7–144.7 µs.
Forcing a second audit increased the second write time in both sizes.
These ratios are for one operation. They cannot predict a session rate.

## Other costs

Per-file µs, p50 / p95 of batch time divided by actual batch size.
Pin and install are separate on the write path. Reopen combines them
before the verification pass. Detach includes sync, audit and close.

| Files / arm | Pin | Install | Detach | Reopen | CPU s/GiB | MiB written |
|---|---:|---:|---:|---:|---:|---:|
| 256 normal | 191 / 280 | 143 / 164 | 3231 / 3776 | 300 / 384 | 82.87 | 80 |
| 256 audit | 198 / 289 | 138 / 164 | 3380 / 3856 | 286 / 367 | 87.23 | 80 |
| 2,000 normal | 218 / 255 | 138 / 159 | 3422 / 3897 | 260 / 370 | 86.11 | 625 |
| 2,000 audit | 208 / 250 | 138 / 162 | 3458 / 3975 | 262 / 339 | 90.50 | 625 |

Preparation p50 was 1.12 / 1.16 s at 256 files and 9.40 / 9.32 s
at 2,000 (normal / audit). Child CPU includes creation, writes,
synchronization, reacquisition, verification and cleanup. Logical
payload writes totaled 1,410 MiB. The two pilot arms cost a further
16 MiB. Five invalid inputs were refused before writing.

[Tool tests](../../bench/file_io/test_reopen.py) first failed to import
the reporter and dispatch failed to forward the new command. The
suite covers reversal, interruption, missing final batch, wrong lengths,
extra receipts and the budget. No Windows measurements or working
2,000-member selection could be inferred from this original experiment.

## Linux download and reopen

On 2027-01-02 compare 9b3a875b with the many-file change on top of it.
Linux arm64 Btrfs, release, Python 3.11, no concurrent builds or external network.
Use the [capacity client](../../bench/network/capacity/profile/download/reopen.rs)
and [controller](../../bench/network/capacity/files.py) with
`--before` and `--after` pointing to the release binaries. SHA-256 prefixes
b51c0e54cb56c7f3 and c4253ecccad74efd. Repeat five times after verifying
the link guard and pause audit. Each sequence uses
AB, BA, AB at 256 files, followed by three 2,000-file runs on B. Recreate
the profile and supervisor for each sample. Verify all bytes after close.

First send includes parsing, preparation and the first full 16 KiB response
at the peer. Download spans first request through verified completion,
including a 100 ms polling interval. Total spans start through completion.
Take each median separately. Peak KiB is the largest client high water mark
through exit, including reopen where applicable. Sample the live address
space before and at completion too. The early pilot reused a Python parent,
so its inherited high water marks do not enter these results.

| Files and bytes each | Build | Runs | First send ms | MiB/s | Download ms | Total ms | Peak KiB |
|---|---|---:|---:|---:|---:|---:|---:|
| 256 × 1 MiB | A | 15 | 816.67 | 273.22 | 936.99 | 1,753.63 | 28,108 |
| 256 × 1 MiB | B | 15 | 792.18 | 347.01 | 737.74 | 2,423.05 | 28,108 |
| 2,000 × 16 KiB | B | 15 | 688.70 | 6.52 | 4,791.71 | 5,480.59 | 33,076 |

The 2,000-file profile reopened in 99.26 ms, 3,807.65 ms including
an explicit full recheck without the network. The smaller files have a
different payload size, piece size and number of durable first writes.
This does not bound the wait for arbitrary large layouts.

At 256 files the range was 152.1–306.3 and 155.8–404.3 MiB/s. Separate
medians do not add. The transfer median improved while the end-to-end
median rose by 669 ms. Five of 15 transfers in B took about 1.64 s and
five startups exceeded one second, with just one overlap. Mean total
time rose from 2.013 to 2.170 s. In the previous 15 pairs before the
last custody fixes the transfer median changed from 247.04 to 301.29
MiB/s and total median fell from 2.552 to 2.454 s. Do not infer a speedup.

To check a sustained transfer use the same two binaries, peer, polling
and byte verification. Set the controller's 256-file width to 4 MiB
and run just this workload in ABBA order three times (12 GiB). The
median download was 275.79 vs 280.23 MiB/s, range 252.9–280.7 vs
272.9–280.8. Total median was 5.110 vs 4.443 s. Maximum live high
water marks were 28,272 vs 28,104 KiB, slightly above the exit figures
of 27,988 vs 27,992. This longer transfer shows no sustained regression.

In an earlier pilot, deferring nonempty members beyond 16 even at 256
files brought the median down from 271.84 to 97.06 MiB/s. Changing
just that registration threshold in the diagnostic build restored a median of
272.6 MiB/s. Keep the same 128 open slots and register up to 256 together.

## Custody and recovery

The read-only test first saw 130 pins. The writer test then observed
five syncs for a single changed file. Both now use one window. Exercise
[rotation](../../adapters/ito-fs/src/write_handle/tests/rotation.rs),
out-of-space retry, failed sync with uncertain result and substitution
while closed. A failed sync on detach or install initially lost all 127
handles. Keep custody and fence further transfers until retirement on an
unknown outcome. [Child exits](../../adapters/ito-fs/src/container/saved/tests/reservations/interruption.rs)
cover two creation pages and five cuts from reservation to authorized write.
An unmarked empty file remains untrusted and needs owner intervention.
The [selection cases](import-limits.md) exercise the real profile separately.
