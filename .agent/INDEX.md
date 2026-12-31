# Agent index

Start here. Find what you want to do, open that one page, follow its links. `.agent/` holds rules, code locations,
steps and evidence in English. `docs/` explains Ito to people in Chinese, starting at
[docs/README.md](../docs/README.md).

## Before you start

| You want to | Read |
|---|---|
| Begin any piece of work, keep notes | [start-work](playbooks/start-work.md) |
| Know the rules and what "must" means | [rules](rules/README.md) |
| Know what a host may rely on, and what `T06` or `B04` mean | [behaviour](rules/behaviour.md) |
| Name something | [naming](rules/naming.md) and the glossary: [core](rules/terms/core.md), [data](rules/terms/data.md), [network](rules/terms/network.md), [runtime](rules/terms/runtime.md) |
| Understand the layers and one path end to end | [overview](map/overview.md), [managed profile](map/profile.md), [managed call checks](evidence/managed-waits.md) |

## Change or understand code

| Topic | Read |
|---|---|
| Commands, receipts, grants, limits | [commands](map/commands.md) |
| Creating a writer, lost create replies | [delivery](map/delivery.md) |
| Pause, resume, stop, late replies | [control](map/control.md) |
| Reopen, backups, releasing files | [recovery](map/recovery.md) |
| Directories, file handles, read leases | [files](map/files.md) |
| Choosing files, layouts, boundary files | [selection](map/selection.md) |
| Playback while downloading | [playback](map/playback.md) |
| Checkpoints, restart, recheck, dead processes | [checkpoint-and-restart](map/checkpoint-and-restart.md) |
| Uploading and sharing goals | [sharing](map/sharing.md) |
| Network policy, listening, proxy | [network](map/network.md), [managed shares](evidence/network-shares.md), [listener replacement](evidence/listener-replacement.md), [managed listeners](evidence/managed-listening.md), [gateway fallback](evidence/managed-mapping.md) |
| Trackers, magnets, credentials, DHT, PEX | [sources-and-trackers](map/sources-and-trackers.md) |
| Snapshots and subscriptions | [watch](map/watch.md), [list checks](evidence/list-updates.md) |
| Session queue, budgets, `Busy` and `OutOfRange` | [scheduler](map/scheduler.md), [queue tests](evidence/session-queue.md) |
| Clean shutdown | [shutdown](map/shutdown.md), [drain checks](evidence/drain-wakeups.md) |
| SQLite, threads, schema | [store](map/store.md) |
| libtorrent driver and its threads | [driver](map/driver.md) |
| C++ bridge, disk interface, native build | [native-bridge](map/native-bridge.md) |
| Tests, benchmarks, tools, CI | [tests-and-tools](map/tests-and-tools.md) |

## Do something

| Task | Read |
|---|---|
| Run the right checks, build libtorrent | [run-checks](playbooks/run-checks.md) |
| Review a pull request | [review-a-pr](playbooks/review-a-pr.md) |
| Change the database format | [change-the-database-format](playbooks/change-the-database-format.md) |
| Write a crash test | [write-a-crash-test](playbooks/write-a-crash-test.md) |
| Measure performance | [measure-performance](playbooks/measure-performance.md) |
| Write a plan | [write-a-plan](playbooks/write-a-plan.md) |
| Clean up after a merge | [after-merge](playbooks/after-merge.md) |

## Know what is proved

| Question | Read |
|---|---|
| What works, and under which conditions | [capabilities](evidence/capabilities.md), [task status](evidence/managed-profile-status.md), [read failures](evidence/managed-profile-read-failures.md) |
| What is open on each platform | [platforms](evidence/platforms.md), [exit proof](evidence/engine-exit-proof.md), [Linux containers](evidence/linux-exit-proof.md), [Windows NTFS](evidence/windows-exit-proof.md) |
| Windows candidate device, host checks and local diagnostics | [windows-host](evidence/windows-host.md) |
| Windows queue, transfer and playback ratios by piece size | [windows-benchmarks](evidence/windows-benchmarks.md) |
| Running checkpoint flushes and playback waits on Windows | [windows-checkpoints](evidence/windows-checkpoints.md) |
| Windows background and synchronous batch flush experiments | [windows-writeback](evidence/windows-writeback.md) |
| Windows owner and helper flushes on shuffled sparse pieces | [windows-scattered](evidence/windows-scattered.md) |
| Choosing a Windows flush batch under fixed wait limits | [windows-writeback-batches](evidence/windows-writeback-batches.md) |
| Playback and throughput with early Windows flushes | [windows-engine-writeback](evidence/windows-engine-writeback.md) |
| Windows checkpoints with four large files or 256 small ones | [windows-multifile-checkpoints](evidence/windows-multifile-checkpoints.md) |
| Opening and closing the Windows writeback handle | [windows-writeback-open](evidence/windows-writeback-open.md) |
| Windows sparse creation, allocation and transfer costs | [windows-sparse](evidence/windows-sparse.md) |
| Windows audit access and process handles | [windows-audit-open](evidence/windows-audit-open.md), [directory checks](evidence/windows-directory-checks.md) |
| Windows managed I/O, path audits and per-block call times | [windows-block-costs](evidence/windows-block-costs.md) |
| The same diagnostics on the Mac, compared with Windows | [mac-windows-ratios](evidence/mac-windows-ratios.md) |
| Windows native workflow, hosted results, timing and cache limits | [windows-ci](evidence/windows-ci.md) |
| Windows crash recovery and managed file contracts | [windows-contracts](evidence/windows-contracts.md) |
| Windows adapter, multicast, port and child-process checks | [windows-network](evidence/windows-network.md) |
| Windows proxy certificate checks and their limits | [windows-proxy-tls](evidence/windows-proxy-tls.md) |
| Playback speed and duplicate downloads | [playback-latency](evidence/playback-latency.md), [playback-cancels](evidence/playback-cancels.md), [managed playback](evidence/managed-playback.md) |
| Download speed, disk writeback | [download-and-writeback](evidence/download-and-writeback.md) |
| Upload speed | [seeding](evidence/seeding.md) |
| Reopen, CPU cost, hashing cost | [engine-recheck](evidence/engine-recheck.md), [host-cpu](evidence/host-cpu.md), [hashing](evidence/hashing.md) |
| Why it is done this way, what was rejected | [decisions](decisions/README.md) |
| What was merged when | [December 2026](log/2026-12.md) |
