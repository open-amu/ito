# Windows native CI checks

The [workflow](../../.github/workflows/ci.yml) was checked locally on 2026-12-25
through `197830e` and on GitHub Actions on 2026-12-26 at `f2b5f1e`.
For the separate Release suites and their cache keys, see [parallel CI](parallel-ci.md).

## Windows core allocation

At `3178f845` the [Windows core job](https://github.com/open-amu/ito/actions/runs/53118473472/job/164488083134)
started the default workspace at 09:21:03 UTC, the contracts at 09:37:19
and watch at 09:44:20. The snapshot test finished at 09:48:07. The
partition test was still running at cancellation at 09:49:52. The two
Cargo workspaces have independent targets and locks. Run them concurrently
on separate workers, each with the same 30 minute bound and MSVC host
check. Both must pass, even on a documentation change.

The [dispatcher test](../../tools/test_check.py) first got exit 2 for the
new arguments. Joining both invocation lists now gives the complete local
default, with both ignored-test guards. The [workflow test](../../tools/native/test_workflow.py)
also caught the unsplit job. Ten dispatcher and 35 workflow and gate
checks passed locally. The whole default stays available without arguments.

## Hosted results

On 2026-12-26 the [draft PR](https://github.com/open-amu/ito/actions/runs/51883687532)
passed all 13 planned jobs. It skipped the Apple job and Windows AddressSanitizer
(ASan). The [manual run](https://github.com/open-amu/ito/actions/runs/51883730307)
on the same commit passed all 15 jobs including the final gate. Each run had
one Windows Release job producing the [local and administrator receipts](windows-contracts.md#hosted-file-receipts).

| Manual job | Duration (min:sec) | Coverage |
|---|---:|---|
| [Core (Windows)](https://github.com/open-amu/ito/actions/runs/51883730307/job/160408928385) | 17:00 | x64 MSVC, including the [SQLite path limits](platforms.md#windows-sqlite) |
| [Windows platform](https://github.com/open-amu/ito/actions/runs/51883730307/job/160408986972) | 01:40 | Tracker TLS and DPAPI |
| [macOS and iOS](https://github.com/open-amu/ito/actions/runs/51883730307/job/160408986914) | 25:37 | macOS arm64 Debug and Release each passed 322 Rust and 18 CTest cases. iOS device archives and simulator checks passed |
| [Windows Release](https://github.com/open-amu/ito/actions/runs/51883730307/job/160408986930) | 25:37 | 330 Rust and 19 CTest cases, plus the two file suites |
| [Windows ASan](https://github.com/open-amu/ito/actions/runs/51883730307/job/160408987024) | 28:55 | 330 Rust and 19 CTest cases |

The manual Windows Release job matched the Apple job. ASan took 3 min 18 s
longer. The [time budget](../../docs/plans/windows-port/tests-and-acceptance.md#ci)
applies only to jobs in the same PR run. The draft had no Apple duration to
compare. Neither manual MSVC build restored a prior object cache. Each recorded
one hit and 426 misses, leaving reuse across hosted runs unverified.

On 2026-12-27 the [ready PR run](https://github.com/open-amu/ito/actions/runs/52054904787)
at `91eecc6` passed. From job start to completion, Windows core took 14:36,
Windows native Release 13:52 and the Windows platform check 1:35. All three
finished within the 20:17 Apple duration. Windows ASan runs separately on
manual dispatch and pushes to main, so it has no same-PR time comparison.

## Selection and reporting

- `a2506e2` passed ten scope tests on Windows and Fedora. The Bash planner
  covered native, platform, Windows files, unrelated changes, missing base and
  failed fetch. The existing six job bodies retained their commands and guards.
- `e83d9b4` passed the [gate tests](../../tools/native/test_gate.py) across 32 scope
  combinations and seven event and ref pairs. Inconsistent plans, absent outputs,
  missing contexts and wrong job or step results were rejected. The CLI used
  the event and ref even when an extra plan output contradicted them.
- The [workflow tests](../../tools/native/test_workflow.py) passed on Fedora, including
  the Bash planner. Windows passed the 15 layout tests. Actionlint 1.7.12
  accepted the workflow. PowerShell parsed the VS script and ten run blocks.
  The [runner](https://github.com/actions/runner/blob/main/src/Runner.Worker/Handlers/ScriptHandlerHelpers.cs)
  propagates the last native exit code. Preparation checks intermediate commands too.

## Toolchain and cache

`bed83b2` selected the launcher. The [published SHA-256](https://github.com/ccache/ccache/releases/expanded_assets/v4.14.4)
matched the downloaded Windows x64 distribution. A wrong digest produced no files.
Toolset, SDK and mode changes had disjoint restore prefixes. A fresh ccache with
no compiler calls failed the activity check. Both direct and preprocessed hits,
or cold misses alone, passed the [tests](../../tools/windows/test_native_cache.py).

The initial Windows 11 x64 host had MSVC 14.44.35207 and SDK 10.0.26100.0.
The [VS selector](../../tools/windows/msvc.ps1) rejected the installation
because it lacked CMake tools. The first checks used the x64 developer shell with
Ninja 1.12.1 and ASan components extracted from matching catalog-verified VS
packages.

A C and C++ header probe on localized MSVC recorded zero headers with default
CMake detection. With [the bridge prefix probe](../../native/ito-lt-sys/cmake/Includes.cmake),
both objects kept the dependency on cold builds and direct hits. Changing only
the header caused two new misses and changed the object. The launcher stayed
out of the compilation database.

## Local results

Core checks included both workspace guards for ignored tests. Fedora x86-64 ran
under WSL on ext4. The Windows 11 x64 checks ran without elevation.

| Date | Checked through | Windows core | Fedora core |
|---|---|---|---|
| 2026-12-25 | `197830e` | 1,224 Rust and 44 Python tests | 1,179 Rust and 636 Python tests, repeated at `d4136f6` |
| 2026-12-26 | `4f91b74` | [Candidate machine checks](windows-host.md#same-user-port-checks) at `8e27a8f` | 1,179 Rust and 643 Python tests |
| 2026-12-26 | `f2b5f1e` | 1,226 Rust tests. Python ran 52 cases with one POSIX-only skip | 1,179 Rust and 645 Python tests |

In all three check rounds, MSVC Release and ASan ran serially. Each mode passed
330 Rust tests, 19 CTest cases and seven PE audits. Both workspaces checked
231 compilation commands and traced 191 native objects each. In the first round
each mode recorded one compiler cache hit and 426 misses.

At `4f91b74` fresh builds used the installed VS 2022 Build Tools with MSVC
14.44.35207, CMake and CTest 3.31.6-msvc6 and Ninja 1.12.1. The VS CMake
directory preceded the virtual environment on the process PATH. Release took
552.8 s and ASan took 774.9 s. Only the ASan executables imported the runtime.
The live probe and contract processes loaded the installed x64 ASan DLL.

## Interrupted checks

On 2026-12-26 under Fedora WSL, sending SIGINT to the dispatcher alone or to
its process group lost the tool's cleanup marker. With `860af26` the POSIX
[dispatcher](../../tools/check.py) replaced itself with the tool. Both
[test cases](../../tools/test_check.py) completed a one-second cleanup and
returned 17. On Windows a simulated interrupt required a second wait and
returned 17 without killing or terminating the child. The core sequence did
not change. The [macOS review](https://github.com/open-amu/ito/pull/63#pullrequestreview-6512015599)
at `f2b5f1e` confirmed both SIGINT cases through the shell wrapper and found
no surviving tool after SIGTERM to the entry.
