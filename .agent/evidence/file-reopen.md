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
2,000-member selection inferred. The 256-member ceiling stays in place.
