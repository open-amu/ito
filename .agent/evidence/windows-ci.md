# Windows native CI checks

On 2026-12-25 the local checks covered the [workflow](../../.github/workflows/ci.yml)
through `197830e`. The starting point was `304881a`. No branch was pushed and
no hosted run was started.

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

The Windows 11 x64 host had MSVC 14.44.35207 and SDK 10.0.26100.0. Its VS
installation lacked CMake tools. The [VS selector](../../tools/windows/msvc.ps1)
rejected this installation. Local runs used the x64 developer shell with
Ninja 1.12.1 and ASan components extracted from matching catalog-verified VS
packages. This did not exercise discovery on the hosted image.

A C and C++ header probe on localized MSVC recorded zero headers with default
CMake detection. With [the bridge prefix probe](../../native/ito-lt-sys/cmake/Includes.cmake),
both objects kept the dependency on cold builds and direct hits. Changing only
the header caused two new misses and changed the object. The launcher stayed
out of the compilation database.

## Local results

| Check | Result |
|---|---|
| Windows core | 1,224 Rust and 44 Python tests, plus the ignored-test guards for both workspaces |
| Windows MSVC release | 330 Rust, 19 CTest, 7 PE audits. 1 cache hit and 426 misses |
| Windows MSVC release with AddressSanitizer | 330 Rust, 19 CTest, 7 PE audits with the ASan DLL. 1 cache hit and 426 misses |
| Fedora core | 1,179 Rust and 636 Python tests, both workspaces and ignored-test guards |

Each native mode audited 231 compilation commands and traced 191 native objects
in each workspace. The two native modes ran in sequence. The local file runner
produced 13 distinct receipts. The non-CI admin attempt failed before creating
fixtures. Release test listings contained the two symbolic link cases and one
short name case. Listing them supplied no passing receipts.

## Still open

The two hosted jobs, their actual cache restores and all three administrator
receipts need GitHub Actions. Compare Windows and macOS durations on the same
eligible pull request. Local runs cannot measure that budget. See the
[acceptance plan](../../docs/plans/windows-port/tests-and-acceptance.md#ci)
and the separate [file fixture limits](windows-contracts.md).
