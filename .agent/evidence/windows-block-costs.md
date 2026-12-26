# Windows managed calls during a download

[All six Windows download pairs](windows-benchmarks.md#transfer) were below 0.85 with equal startup
credit. A separate trace on the [same candidate](windows-host.md#environment) found that periodic
path audits took 34.5% of the download window at 1 MiB and 22.8% at 4 MiB.

## Method

2026-12-26 UTC, `e73035f`, ordinary user on AC, local NTFS, VS 2022 x64 Release, CMake 3.31.6-msvc6,
Ninja 1.12.1, Rust 1.99.1, uv Python 3.13.18. No cache purge, other benchmark or concurrent build.
This was a one-off diagnostic. No profiling hooks or changed permissions in the shipped code.

- Follow the [release checks](../../tools/native/network.py) for `python -X utf8 -B tools/check.py network throughput`.
  Build the original and an instrumented archive with `cargo bench --locked --offline --manifest-path tests/Cargo.toml --target x86_64-pc-windows-msvc --no-default-features --features native --bench network_throughput --no-run`.
  Both linked the same bridge with 191 objects and 232 compile commands checked.
- Call [sample](../../bench/network/throughput/check.py) with `managed`, a fresh directory and
  `uncapped` source, first at 1 then 4 MiB. Order per size was original, timed, timed, original.
  Each sent 64 MiB over encrypted loopback in each direction. Verify the source digest, payload
  and sink through EOF. The instrumentation covers only the download.
- Start at [grant](../../bench/network/throughput/transfer.rs), stop at verified idle possession.
  Record start, duration and argument size at each [managed entry](../../adapters/ito-fs/src/write_handle/managed.rs)
  with per-thread counters and a preallocated 16,384-row buffer. Serialize after close.
  The entries did not overlap. Keep the final flush separate from payload accesses.
- Use `Instant` around each selected call. Preserve error capture before sampling. Record
  [audit_length inside before](../../adapters/ito-fs/src/pin.rs) separately. Its time includes
  calls within it. Do not add nested times. No payload check was removed or cached.

## Download window

Times in ms. Read, write and flush sum managed entries. Audit is included in reads and writes,
excluding flush. Share uses elapsed download time. Rate ratio compares timed with paired original.

| Piece MiB | Original | Timed | Read | Write | Flush | Audit | Audit share | Rate ratio |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 452.37 | 438.84 | 5.91 | 196.39 | 35.82 | 149.54 | 34.08% | 1.031 |
| 1 | 483.64 | 427.60 | 6.36 | 196.23 | 48.17 | 149.50 | 34.96% | 1.131 |
| 4 | 448.49 | 411.08 | 93.06 | 65.07 | 29.32 | 95.12 | 23.14% | 1.091 |
| 4 | 392.66 | 411.13 | 90.98 | 59.72 | 31.38 | 92.57 | 22.52% | 0.955 |

Each row below covers two candidates, 256 MiB transferred. Process counters include startup,
seeding, teardown, pipe writes and any trace output. They cannot measure physical I/O.

| Piece MiB | Build | Download MiB/s in run order | CPU s/GiB transferred | Process write bytes |
|---|---|---:|---:|---:|
| 1 | Original | 141.48 / 132.33 | 14.12 | 137,269,251 |
| 1 | Timed | 145.84 / 149.67 | 15.75 | 137,500,731 |
| 4 | Original | 142.70 / 162.99 | 15.06 | 137,269,253 |
| 4 | Timed | 155.69 / 155.67 | 14.75 | 137,742,771 |

## Operations and 16 KiB blocks

Each row pools two timed downloads, 8,192 blocks in that direction. All reads were 1 MiB.
Writes ranged from 16 to 1,024 KiB. Divide totals by 8,192 for per-block figures. Nearest-rank
p50 and p95 cover actual entries in µs. Selected calls exclude path opens.

| Piece MiB | Entry | Entries | With audit | p50 / p95 | µs/block | Calls/block | Call µs/block |
|---|---|---:|---:|---:|---:|---:|---:|
| 1 | Read | 128 | 0 | 79.7 / 218.4 | 1.50 | 0.172 | 1.47 |
| 1 | Write | 1,161 | 64 | 27.0 / 4,023.7 | 47.93 | 2.871 | 13.24 |
| 4 | Read | 128 | 32 | 124.0 / 5,882.6 | 22.47 | 0.828 | 2.94 |
| 4 | Write | 2,537 | 32 | 20.1 / 64.6 | 15.23 | 4.063 | 13.33 |

We timed 11 selected calls per regular entry and 179 per audited entry (159 at eight API sites,
18 metadata queries and token drops, two positioned transfers). Path depth, tokens, descriptor
size and short I/O can change the counts. Wrappers include pseudo-handle lookup and immediate
error capture. We excluded [timers](https://learn.microsoft.com/en-us/windows/win32/sysinfo/acquiring-high-resolution-time-stamps)
and collected no [kernel trace](https://learn.microsoft.com/en-us/windows/win32/etw/syscallenter).

- Five [file checks](../../adapters/ito-winfs-sys/src/handles.rs) for ID, [metadata](https://github.com/rust-lang/rust/blob/58cf8f9c35b355199727627d07ae34a4e2846d67/library/std/src/sys/fs/windows.rs), disk type, attribute tag and standard information including link count.
- Four [token operations](../../adapters/ito-winfs-sys/src/privacy/user.rs) to try the thread, open the process token, read its user and close it. One [security descriptor query](../../adapters/ito-winfs-sys/src/privacy.rs).
- One [positioned transfer](../../adapters/ito-fs/src/os/windows/transfer.rs) via Rust [handle I/O](https://github.com/rust-lang/rust/blob/58cf8f9c35b355199727627d07ae34a4e2846d67/library/std/src/sys/pal/windows/handle.rs). Audits repeat checks on directories and files and read the ownership record.

At exactly 16 KiB, regular writes took 19.9 / 57.6 µs at p50 / p95 with 1 MiB pieces
(632 writes) and 18.3 / 40.1 µs with 4 MiB (1,749 writes). Means below cover all regular
entry sizes. Whole entries include timers, local ACL checks and unmeasured work.

| Piece MiB | Entry | Five file checks | Token | Descriptor | Transfer | Whole entry |
|---|---|---:|---:|---:|---:|---:|
| 1 | Read | 16.78 | 3.47 | 2.41 | 71.68 | 95.81 |
| 1 | Write | 13.78 | 2.71 | 1.94 | 37.63 | 57.10 |
| 4 | Read | 18.59 | 3.86 | 2.62 | 110.65 | 137.19 |
| 4 | Write | 11.12 | 1.99 | 1.63 | 11.20 | 26.75 |

## Path audits

[Pin](../../adapters/ito-fs/src/pin.rs) charges writes and verification reads together. A permit
covers up to 4 MiB or 250 ms. Each trace contained 32 full audits, starting on the first
write and recurring every 4 MiB. At 1 MiB all were on writes, with 2 MiB written between audits.
At 4 MiB they alternated between writes after verification reads and reads after 4 MiB of writes.
Only audits following new writes were slow. Audit p50 / p95 was 4.64 / 6.31 ms at 1 MiB.
At 4 MiB it was 0.62 / 0.81 ms on writes and 5.12 / 6.52 ms on reads.

### Where the audit waits

One additional 1 MiB trace timed nested intervals in the same setup. 64 reads, 523 writes,
32 write-side audits and a separate 37.11 ms flush. Elapsed 415.83 ms, 153.91 MiB/s,
14.88 CPU s/GiB transferred and 68,803,259 process write bytes. Rows overlap by design.
The threshold was half of cumulative audit time.

| Interval | Calls per audit | Total ms | p50 / p95 per audit (ms) |
|---|---:|---:|---:|
| Complete audit | 1 | 153.07 | 4.77 / 6.78 |
| Container check | 1 | 17.89 | 0.52 / 0.95 |
| Payload lookup | 1 | 133.63 | 3.95 / 6.18 |
| Payload open and private-file checks inside lookup | 1 | 129.24 | 3.87 / 5.97 |
| Payload stamp verification inside lookup | 1 | 4.17 | 0.09 / 0.24 |
| Close temporary payload handle | 1 | 0.48 | 0.01 / 0.05 |
| Native file opens for read across the audit | 3 | 128.78 | 3.86 / 5.93 |
| Native directory opens | 9 | 3.55 | 0.09 / 0.26 |
| Named stream opens | 3 | 2.43 | 0.06 / 0.12 |

[Reopening the payload](../../adapters/ito-fs/src/container.rs) and checking its privacy took
84.4% of audit time and 31.1% of download time. The three [native opens for read](../../adapters/ito-winfs-sys/src/open/native.rs)
include the [seal](../../adapters/ito-fs/src/root/owner.rs) and [guard](../../adapters/ito-fs/src/guard.rs)
inside the container check. Subtracting that entire check gives a conservative lower bound
of 110.88 ms for the payload's own [NtCreateFile](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntcreatefile)
across this run. The first payload open and checks took 0.026 ms before any payload write.
Slow reopens followed writes. A scan on open is plausible. The timers cannot separate the file system,
scheduling and [filter callbacks](https://github.com/microsoft/Windows-driver-samples/blob/main/filesys/miniFilter/scanner/filter/scanner.c#L1054-L1153).
This observation applies only to the 1 MiB follow-up.

### Slow writes

Longest managed write in each trace, numbered from one. Times in ms from grant for Start, durations
elsewhere. Residual sums **all** audited writes less their audits. The last row is the separate trace.

| Piece MiB | Write # | KiB | Start | Entry | Audit | seek_write | Residual |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | 3 | 16 | 8.721 | 11.656 | 0 | 11.589 | 9.286 |
| 1 | 1 | 16 | 0.687 | 16.178 | 0.607 | 15.571 | 21.655 |
| 4 | 1 | 16 | 0.989 | 9.105 | 0.811 | 8.293 | 20.237 |
| 4 | 1 | 16 | 0.864 | 11.933 | 0.608 | 11.325 | 17.136 |
| 1 | 37 | 160 | 16.893 | 12.664 | 6.222 | 6.441 | 19.394 |

`seek_write` took 30.91 of 30.94 ms at 1 MiB (about 15 ms per download) and 37.36 of 37.37 ms
at 4 MiB. Why it took that long remains open. The longest entry came first in three traces.
No offsets were recorded to test zero filling.

## Scope

With unchanged engine code, the original 1 MiB downloads were 19–27% faster than the
[earlier median](windows-benchmarks.md#transfer) of 111.59 MiB/s. The paired range misses
session variation. Instrumentation may affect scheduling. Never subtract these audit shares
from the earlier ratio. Keep all checks intact.

All nine trials passed with 1,728 MiB including sources and sinks, no retries. Each SHA-256
covers LF-terminated JSON summaries including the trace digests.

- Eight interleaved trials `984c168c6a6ec4e22485f43f118aa3e197aeba3d811d9d7ee3ddc403f4f5738f`
- Separate trace `803bd3bcd753d4893271bb1d1782edee184684d5f51a47f37abf0acd12d2c5cb`
