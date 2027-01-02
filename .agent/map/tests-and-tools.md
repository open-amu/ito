# Tests, benchmarks, tools and CI

## Workspaces

- Root workspace: product crates with unit tests next to the code.
- [`tests/`](../../tests/Cargo.toml): a separate workspace that assembles runtime, store, files and the real driver. Shared fixtures are in [`tests/src/`](../../tests/src). Every target is declared by hand, so a new top-level test file needs a `[[test]]` entry.
- [`bench/`](../../bench): measurement programs. The Rust ones are bench targets of the `tests/` workspace, the Python ones drive and judge them.

Both workspaces use the [same Cargo setting](../../.cargo/config.toml) to optimize
the bundled SQLite library in local debug builds, including test replays.
The [managed profile](../../crates/ito-profile/Cargo.toml) keeps the native driver optional.
[Native checks](../../tools/native/check.py) test the package with `native` and run its examples.
Linux UBSan may need a pipe to check virtual calls during native startup.
[The runner](../../tools/native/descriptor_tests.py) audits a plain native test binary for
[three startup cases](../../crates/ito-profile/src/coordinator/tests/root/descriptors.rs), including
[pause at the first seal](../evidence/parallel-ci.md#descriptor-pressure). Their parent and pause
after the first live sample keep UBSan. Require success and the exact marker from each child.
The [offline example](../../crates/ito-profile/examples/managed_profile.rs) uses a temporary profile
and a source-free torrent. It must run without a host-driven loop or a session identifier.
Add [profile contracts](../../tests/contracts/libtorrent/profile.rs) to the audited `libtorrent`
host binary so the portable peer stays independent of platform key stores.

## Crash tests

A supervisor waits for a barrier, kills the child and checks what survived.
[crash.rs](../../tests/src/crash.rs) keeps stdin open until the kill is confirmed.
Use the [crash test playbook](../playbooks/write-a-crash-test.md) for exit evidence and lock handoff.

| Test target | Real driver | Covers |
|---|---|---|
| `restart`, `lost_reply`, `atomicity`, `managed`, `shutdown`, `selection_restart`, `network_restart` | no | Durable state after host death |
| `libtorrent` (includes `faults/checkpoint`, `offline`, `profile`, `lost_writer`, `keychain`, `network/physical`) | yes | Host and writer death, key rotation with macOS Keychain or Windows DPAPI |
| `libtorrent_peer` (includes `faults/wan`) | yes | Transfers, Linux-only network namespaces |

## Remount probes

Build the [probe](../../tests/src/bin/remount_probe.rs) with
`cargo build --locked --manifest-path tests/Cargo.toml --bin remount_probe`.
Use [process lock evidence](../evidence/capabilities.md#process-lifetime-lock) for the verified scope.

- On XFS, ext4 and Btrfs the [Linux harness](../../tools/ci/remount.sh) checks lock exclusion after
  lazy unmount and new sequences on reattachment at the same and a different loop number.
  After one detach, [confirm the mapping has gone](../../tools/ci/loop_detach.py)
  within the same 10 seconds. Cleanup cannot reissue an uncertain detach.
  The [SQLite fixture](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen/remount.rs) covers
  death, `Busy` after lock loss, a hidden live owner on a changed disk and Btrfs snapshot exclusion.
  Core adds [container restart](../../tools/ci/container_restart.py) and [writes after handoff](../../adapters/ito-volume-sys/tests/late-writes.c)
  with an early-close control. Both Linux lanes use the production platform check.
  During mounted Linux [native replay](../../tools/native/check.py), finish the bridge
  and driver first. The profile and contract binaries use separate native tables and
  temporary roots. [Join both](../../tools/native/test_replay.py) before releasing the
  driver-free fixture or the mount, even on failure.
- On Windows x64 [ordinary processes](../../tools/windows/remount-owner.ps1) perform all profile
  operations. The [elevated fixture](../../tools/windows/remount.ps1) owns one disposable NTFS VHDX.
  The [old owner](../../tests/src/bin/remount_probe/process_lock/windows.rs) tries writes after reattach.
  See [manual procedure](../../docs/platforms/windows.md) and [results](../evidence/windows-exit-proof.md).
- On macOS arm64 run `python3 -I tools/ci/remount_macos.py tests/target/debug/remount_probe`.
  The [supervisor](../../tools/ci/remount_macos.py) uses disposable APFS and journaled HFS+ images.
  It can force a detach while the [bound writer](../../tests/src/bin/remount_probe/process_lock.rs)
  still holds its descriptor. Check `Busy` and an unchanged record while it lives, then verify
  retirement of the unsealed writer and the same file claim on a second open after SIGKILL.

## Tools

| Path | Purpose |
|---|---|
| [check.py](../../tools/check.py) | Dispatches default checks, their two MSVC jobs (`windows-core workspace` and `windows-core contracts`) and `native`, `platform`, `network`, `bindings`, `mobile`, `file-reopen`, `baseline`, `windows-volume`, `windows-files`, `windows-io`, `windows-writeback`. [check.sh](../../tools/check.sh) is the Unix wrapper |
| [Android probe](../../tools/network/store_android.py) | Verify the disposable AVD name before installation. Run [instrumentation](../../adapters/ito-credentials/android/tests/StoreProbe.java) once per role and require its result plus the synced marker before force-stop. Never replay a write on failure |
| [volume.py](../../tools/windows/volume.py) | Requires one successful directory flush test and one matching ordinary-user receipt. [Negative tests](../../tools/windows/test_volume.py) run on both platforms |
| [Identity renewal](../../bench/file_io/reopen.py) | [Managed write path](../../bench/file_io/reopen.rs) with new pins and full readback in 128-file batches. [Receipts](../../bench/file_io/test_reopen.py) require complete AB/BA pairs, exact coverage and a fixed write budget |
| [Windows file diagnostic](../../bench/file_io/diagnostic.py) | Isolated [MSVC worker](../../bench/file_io/windows.rs) and [child counters](../../bench/file_io/counters.py). [Tests](../../bench/file_io/test_diagnostic.py) enforce the fixed write budget, refusal and cleanup |
| [contention.py](../../tools/native/contention.py) | Audit the exact host executable from the current Cargo build before timing in-memory playback and upload contention |
| [network.py](../../tools/native/network.py) | Run the [throughput](../../bench/network/throughput/check.py) and [playback](../../bench/network/playback/process.py) probes against the audited benchmark and a separate static peer. Windows core checks the runner, linkage and both Python suites without starting a transfer |
| [Playback cancellations](../../bench/network/playback/cancels.py) | The [native receiver](../../native/ito-lt-sys/probe/playback/cancels.cpp) separates repeated requests from duplicate arrivals across three delayed suppliers. [Tests](../../bench/network/playback/test_cancels.py) enforce counter agreement, window limits and paired order |
| [Profile capacity](../../bench/network/capacity/profile.rs) | The [external observer](../../bench/network/capacity/lifecycle.py) counts descriptors and workers on macOS. [Paired Linux downloads](../../bench/network/capacity/download.py) time identical payloads on isolated loopback. [Tests](../../bench/network/capacity/test_lifecycle.py) reject incomplete pairs and resource leaks |
| [Managed playback](../../bench/network/capacity/playback.py) | The [paced sender](../../bench/network/capacity/paced.py) matches cancellations to requests. The [host](../../bench/network/capacity/profile/download/playback.rs) measures delivery. [Group checks](../../bench/network/capacity/waits.py) keep one control per group and distinguish sealed completion from peer observations |
| [Single session connections](../../bench/network/capacity/connections.py) | The [peers](../../bench/network/capacity/connections_peer.py) gate on all requests. The [host](../../bench/network/capacity/profile/download/manual/connections.rs) checks seeks and actual late copies. [Tests](../../bench/network/capacity/test_connections.py) check balanced order and byte accounting. Investigate surplus above 5% on download. Report speed, memory and wait |
| [Read-only session](../../bench/network/seed_session/trial.py) | [One disk](../../native/ito-lt-sys/probe/seeding/disk/worker.cpp) gates 100 senders in the same session. [Receivers](../../bench/network/seed_session/receivers.py) verify every block through EOF. [Comparison](../../bench/network/seed_session/comparison.py) requires eight live downloaders with synchronized playback |
| [Profile linkage](../../tools/native/linkage.py) | Only the macOS capacity binary uses `--profile-benchmark`. It must include the swarm and tracker bridges. The [Apple verifier](../../tools/native/apple_trust.py) must account for exactly the ten pinned system certificate imports. The native bridge may import none. [Negative cases](../../tools/native/test_linkage.py) also cover a substituted library path and missing static symbols |
| [Loopback peers](../../native/ito-lt-sys/probe/fixture/network.cpp) | Match the managed session's OS write cache. The [throughput check](../../native/ito-lt-sys/probe/throughput/limits.hpp) reads the live setting on the source, bare candidate and receiver before transfer. Rate-limited throughput peers get the same [start credit](../../native/ito-lt-sys/probe/throughput/startup.cpp) as Ito. The separate [playback peer](../../native/ito-lt-sys/probe/playback/main.cpp) has no credit. Its [WAN stream](../../bench/network/wan/playback.py) may favor Ito on first frame. The bare role times only completed downloads |
| [Running checkpoints](../../bench/network/throughput/checkpoint.rs) | The Windows [supervisor](../../bench/network/throughput/running.py) verifies loopback transfers of one or more [payloads](../../bench/network/throughput/peer.py) in manifest order. Time [writer flushes](../../bench/network/throughput/checkpoint/writer.rs), [playback](../../bench/network/throughput/checkpoint/playback.rs) and progress replies on one clock. [Tests](../../bench/network/throughput/test_running.py) reject incomplete traces. [Trace](../../bench/network/throughput/checkpoint/writer.rs) per-file 8 MiB crossings to infer helper switches |
| [Windows writeback](../../bench/file_io/stalls.py) | An isolated [file worker](../../bench/file_io/stall.rs) and [flush modes](../../bench/file_io/stall/flush.rs) compare synchronous reads during writeback. The [layout](../../bench/file_io/stall/pieces.rs) maps arrivals to append offsets or shuffled sparse pieces and checks the holes. [Tests](../../bench/file_io/test_stalls.py) enforce timing, recovery and budget |
| [Windows batch selection](../../bench/file_io/batches.py) | Choose the largest batch meeting fixed checkpoint and wait limits in both high-rate runs. [Tests](../../bench/file_io/test_batches.py) cover ordering, exact limits and independent low-rate confirmations |
| [Trial](../../bench/network/session.rs) | On Windows create a protected child under the empty workspace. The [supervisor](../../bench/network/throughput/peer.py) checks the payload there and keeps the temporary profile inside the trial. [Pipe readiness](../../native/ito-lt-sys/probe/supervisor.py) bounds each [channel reply](../../bench/network/throughput/channel.py) |
| [contracts.py](../../tools/windows/contracts.py) | Exact [Windows file cases](../../tests/platform/windows.rs), [process observations](../../adapters/ito-process-sys/src/windows/tests.rs), [handoff](../../adapters/ito-sqlite/src/process_lock/file/tests/reopen.rs) and [short-name collision](../../adapters/ito-winfs-sys/src/open/tests/short_name.rs). [Fixture checks](../../tools/windows/fixtures.py) run before issuing receipts. [Runner tests](../../tools/windows/test_contracts.py) cover negative controls |
| [test_check.py](../../tools/test_check.py) | Entry, subprocess failures, arguments, MSVC job equivalence and Unix workspace coverage. POSIX replaces the dispatcher on subcommands. Windows waits through Ctrl-C so the child can finish cleanup |
| [tools/style](../../tools/style) | Module headers, no `mod.rs`, file sizes, leftover ignored tests |
| [tools/documents](../../tools/documents) | Links, anchors, indexes, stage numbers and page sizes of `docs/` and `.agent/` |
| [tools/architecture](../../tools/architecture) | Dependency edges |
| [tools/migrations](../../tools/migrations) | Append-only migration digests |
| [tools/native](../../tools/native) | Fetch, verify, build and audit the native inputs, isolated network runs |
| [windows_build.py](../../tools/native/windows_build.py), [msvc.py](../../tools/native/msvc.py) | Developer shell, Cargo link inputs, Ninja dependencies and cl command lines |
| [coff.py](../../tools/native/coff.py), [pe.py](../../tools/native/pe.py) | MSVC archive members and symbols, executable sections, DLL imports and linker map owners. [Check all public definitions](../../tools/native/test_linkage.py) against their expected objects on every host |
| [tools/network](../../tools/network) | Platform TLS and key store archives, public smoke test |
| [platforms.py](../../tools/network/platforms.py) | Windows-only trust archive, separate tracker and verifier test receipts. [Negative tests](../../tools/network/test_platforms.py) catch omissions and duplicates |

## CI

[ci.yml](../../.github/workflows/ci.yml) has one required result, `CI result`.
Linux core, every Linux core replay and both Windows core suites run every time.
[Core replays](../decisions/linux-replays.md) each get a Linux runner and prebuild both
workspaces before changing the temporary directory to the noexec volume.
When native is selected, require a separate Linux replay job. Prebuild its
four suites once with `native --prepare-replay`, then run all three mounted passes.
The ordinary debug job still runs WAN verification on the same build as its checks.
Linux ASan uses the [same two-suite overlap](../../tools/native/check.py)
as the mounted checks. It retains doctests and both ignored-test scans.
The native plan also requires an Android engine link, even on drafts.

Drafts skip all Apple jobs. Otherwise `macos_core` runs both workspaces.
Native changes select `macos_debug` and the device link and simulator recovery
[exercise](bindings.md) in `macos_ios`. Platform changes select the three platform
steps in that same job. Each step must report its own outcome when the job runs.

Windows core checks the default members and non-native test workspace separately
on x64 MSVC. Retain the style tests and both ignored-test guards.
[changes.py](../../tools/native/changes.py) selects both Release jobs
for native, platform or Windows file changes. Each builds and audits its own bridge.
`windows_workspace` runs CTest, the three packages and examples. Require separate
results for native, local files and elevated files. `windows_contracts` runs the
restart fixture and both contract binaries, including both managed PE audits.
The [suite tests](../../tools/native/test_windows_suites.py) compare the two runs
with the full local command. Apple and Windows jobs each have their own Boost
cache key, object cache key and object restore prefixes.

On manual runs and pushes to main, require `macos_release` for native scope
and both `windows_address_workspace` and `windows_address_contracts` for Windows scope.
Each instrumented build runs its own share of the [same inventory](../evidence/parallel-ci.md#windows-addresssanitizer).
[gate.py](../../tools/native/gate.py) uses the event and ref to check each job and its steps. Check the
[workflow](../../tools/native/test_workflow.py), [gate outcomes](../../tools/native/test_gate.py)
and [command coverage](../evidence/parallel-ci.md) together.

The [iOS store probe](../../tools/network/store_ios.py) allows 240 seconds for the first
installation on a fresh simulator. A timeout fails the check and discards that device.

[Preparation](../../.github/actions/prepare-windows-native/action.yml) fetches locked inputs.
Each build uses [VS Ninja](../../tools/windows/msvc.ps1) and a [verified launcher](../../tools/windows/native_cache.py).
[Cache tests](../../tools/windows/test_native_cache.py) cover the archive, restore keys and
actual use of the launcher. See [local checks](../evidence/windows-ci.md#local-results)
and [hosted jobs and timings](../evidence/windows-ci.md#hosted-results).
