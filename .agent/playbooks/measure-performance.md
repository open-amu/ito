# Measure performance

## Before measuring

- Write down the question, the single variable, the metric and the decision rule first.
- Choose the smallest run that answers it. Diagnostics explain, baselines judge.
- State a write budget. Count seed preparation, both arms, retries and failed runs.
- Compare on the same machine, volume, build flags and data, with the arms interleaved (AB, BA).
- The bare driver must do the same verification work as Ito, otherwise the ratio is meaningless.

## Which command

| Question | Command |
|---|---|
| Hot playback of v1 pieces, judged | `./tools/check.sh network playback --hot-v1 {prepare,preflight,run}` |
| [Duplicate payload during playback](../evidence/playback-cancels.md) | `./tools/check.sh network playback --cancels` on macOS or Linux, 4,608 MiB of logical payload writes |
| Managed first read and seek | `./tools/check.sh network capacity --profile playback` on [isolated Linux](../../docs/guides/profile-measurements.md), 1,728 MiB per matrix |
| Single-session peer grants | `./tools/check.sh network capacity --profile connections` with [16 and 100 connections on the same Linux build](../../docs/guides/profile-measurements.md#一个下载任务的连接数), 2 GiB logical writes per comparison |
| Playback, quick diagnosis | `./tools/check.sh network playback --rounds N` |
| Download and backpressure | `./tools/check.sh network throughput --pressure owner --reuse-slots` |
| Seeding, paired or by receivers | `./tools/check.sh network throughput --seeding {paired,receivers}` |
| Download plus upload or playback | `./tools/check.sh network mixed {duplex,playback} {owner,pump,wait}` |
| Read-only seeding with 100 receivers | `./tools/check.sh network seed-session isolation` then `paired` on macOS. [Trial design](../../docs/guides/profile-measurements.md#只读做种实验) |
| Foreground reads against uploads | `./tools/check.sh network contention` |
| [Renewing identity on small files](../evidence/file-reopen.md) | `./tools/check.sh file-reopen --run` on macOS or Linux, `python -X utf8 -B tools/check.py file-reopen --run` on local Windows NTFS. Charge 1,410 MiB per series |
| Windows buffered file I/O, diagnostic | `python -X utf8 -B tools/check.py windows-io` |
| Windows running checkpoint and playback waits | `python -X utf8 -B tools/check.py network throughput --checkpoints` |
| Windows early flush strategies outside the engine | [Two 70 s rounds per condition](../../docs/guides/performance-testing.md#windows-提前刷盘对照), up to 84,000 MiB, `python -X utf8 -B tools/check.py windows-writeback --run` |
| Windows sparse pieces in shuffled order | [Two reversed rounds](../../docs/guides/performance-testing.md#windows-分散写入), up to 56,000 MiB, `python -X utf8 -B tools/check.py windows-writeback --run --scattered` |
| Windows background flush batch size | [Six trials and up to two confirmations](../../docs/guides/performance-testing.md#windows-刷盘批量), up to 70,000 MiB, `python -X utf8 -B tools/check.py windows-writeback --run --batches` |
| macOS writeback | `./tools/check.sh baseline {writeback,managed-writeback}` |
| Reference session, judged | `./tools/check.sh baseline preflight`, then `session` |
| Emulated wide area network | `./tools/check.sh network wan --release` or `baseline wan` |

For the [Windows candidate](../evidence/windows-host.md) run locally as an ordinary
user on NTFS. Charge 128 MiB of logical payload writes per complete file run,
plus setup and earlier attempts. Keep both the measured bytes and the child
process counters. The [file diagnostic](../../bench/file_io/diagnostic.py) and
`python -X utf8 -B tools/check.py network contention` do not admit a device or
produce a formal session. For the paired machine diagnostic follow the
[three commands](../../docs/guides/performance-testing.md#同一提交的网络对照)
in order on AC at the same commit. Compare within-machine ratios.
On Windows the candidate's CPU and process writes include startup and
teardown across download and seed. Use 128 MiB transferred per timed process.

A judged session needs a host that allows purging the disk cache, also for hot groups.
The hot playback run needs a clean checkout. Local notes (`docs/`, `.agent/`, the root `README.md`
and `AGENTS.md`) may differ from the commit.

## Judging

- Report p50 and p95. Give p99 only with at least 1,000 samples per run.
- Use paired ratios and their interval. If the threshold lies inside the interval the result is
  undecided, not passed.
- Repeat a pair only because an environment check failed, never because of its result. Keep the
  rejected runs.
- Report CPU seconds per GiB and written bytes next to throughput.
- Name the limits of a result: cache state, piece size, rate caps, machine, duration.

Known traps: libtorrent's rate limiter pauses once per second when a cap is reached. It also starts
without credit, so a limited peer can wait up to half a second for its first block. The first
seconds of a transfer differ from the steady state. Whole-machine disk counters include other
programs. The Linux virtual machine is only for differences, not for thresholds.

## Afterwards

Put the conclusion into `evidence/` with commit, date, machine, command and scope. Record a digest
of the raw data, not its location on your disk. Put a rejected idea into `decisions/`.
