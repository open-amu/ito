# One download with mixed-speed sources

2026-12-30, isolated Linux arm64 virtual machine on Btrfs. Python 3.11.16,
Rust 1.99.1, optimized static build. [Procedure](../../docs/guides/profile-measurements.md#一个下载任务的连接数)
with `./tools/check.sh network capacity --profile connections`. A disposable
checkout set only the [connection ceiling](../../limits/bt_session_connections.inc)
to 100. Every client used a fresh database, local tracker and file.
No other builds or tests ran during the measurements.

## Checks and first comparison

At `23eec2e5` the CLI rejected `connections`. The multi-peer test reported
`ModuleNotFoundError` and the existing generator rejected the larger
torrent length. The previous smoke validator rejected a peak at the
trial ceiling of 100. The [receive probes](receive-pressure.md) explain
why the unmodified build could only compare the first arm.

Preflight at 16 and 100 supplied every one of the 8,192 distinct blocks
with all requested peers active in a common 250 ms window. The first
comparison, `cab527b7`, completed all 16 files. The fastest arm used
21,680 KiB against 19,316 KiB in the control, outside the memory gate.
Digest of the 17 emitted JSON lines including LF, SHA-256
`b898128eaf766769818f9a031e181581b86736b63fd18510153d248ec6589943`.

Before that comparison finished, review found the initial demand could
be delayed past the first payload. The parser accepted a late start,
rejected 100 suspended peers for each full batch of 64 disk jobs, and
had no process write or CPU samples. Keep that comparison for diagnosis.
At `013e0315`, gate the senders until every peer has a request and the
reader first reports waiting. Record all 24 starts too. Reject extra
notifications and a throttle interval outside the run. All 60 capacity
tests passed locally. The updated native projection also guards a
callback before the receive buffer has been normalized.

## Corrected comparison at `61b505e3`

Four interleaved rounds per grant. Each of 16 clients wrote and verified
128 MiB. Each 256 KiB piece had 16 blocks. Half of the senders were
limited to 768 KiB/s and half to 256 KiB/s. Profile policy for this
independent host used one share, 512 MiB/s down and 8 MiB/s up.
No cache purge. No source file on disk. Across the two comparisons and
two real preflights, 4,352 MiB of logical payload writes, plus database,
test and build writes. SHA-256 of the corrected 17 JSON lines including LF
`60745627da246b022c6bd359b586816269bd61944dc418a29ad7d090f24bd472`.

| Grant | Median B/s | Range of seconds | Peak KiB, median | Wait p50 / p95 ms | CPU s/GiB | Process write bytes, median |
|---|---:|---:|---:|---:|---:|---:|
| 16 | 7,602,330 | 17.58–17.87 | 19,332 | 375.1 / 1,096.0 | 14.48 | 134,250,496 |
| 32 | 13,869,194 | 9.47–9.68 | 19,654 | 268.5 / 729.6 | 12.12 | 134,283,264 |
| 64 | 25,210,998 | 5.06–5.40 | 21,042 | 162.4 / 389.6 | 11.16 | 134,250,496 |
| 100 | 37,010,616 | 3.46–3.74 | 21,928 | 8.5 / 444.4 | 9.64 | 134,250,496 |

Speed uses the fixed file length and the time from peer release to the
last HAVE on all streams. CPU time and process write bytes cover the
armed host through the final observation. Peak resident memory is
the client process high-water mark before shutdown. Waits pool 96 reads
per grant. All 384 reads matched. The first request started within 875 ns
of the host clock origin. Every trial had all its senders in one 250 ms bin.
All rejected and late copies reconcile with peer sends and client bytes.
Closing left zero client sockets and the independent file check passed.

| Grant | Queue peak | Mean wait µs | Suspensions | Time blocked ms | Actual payload bytes | Late cancels |
|---|---:|---:|---:|---:|---:|---:|
| 16 | 32 | 496 | 0 | 0 | 591,986,688 | 2,178 |
| 32 | 41 | 806 | 0 | 0 | 631,750,656 | 3,818 |
| 64 | 71 | 1,381 | 22 | 52.81 | 686,440,448 | 5,463 |
| 100 | 78 | 1,737 | 643 | 216.54 | 728,809,472 | 5,119 |

Each group had 36,356 jobs. Peak and wait include playback and barriers.
Queue time ends at the start of service. Suspensions count peers separately,
blocked time sums intervals with at least one suspension. The 64-job
watermark concerns outstanding download writes and hashes only.

Only 100 exceeded 95% of the fastest rate. Its resident peak rose 13.43%,
beyond the independent 10% limit. The [decision](../decisions/session-connections.md)
keeps 16. This is a local selection diagnostic. It cannot qualify B01,
a public swarm, a phone, sustained throughput or eight simultaneous downloads.
