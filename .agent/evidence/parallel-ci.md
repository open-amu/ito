# Parallel CI

Compare the [baseline](https://github.com/open-amu/ito/actions/runs/53197926479)
at `28a84722` with the ready pull request for the [split](../../.github/workflows/ci.yml).
The base `1d93b348` has the same tree. Use job start to completion for each row,
run creation to completion for the total. Parallel job durations overlap.
Keep the post-change timings in the review so measuring the final commit
does not require another change to that commit.

## Before and after

Each row runs the same command on both sides except the two Windows selectors.
Every new job checks out the proposed tree and needs only the plan.
The existing 90 minutes per Apple job and 60 per Windows Release job still apply.

| Before | After | Command or action |
|---|---|---|
| Apple | Core | `.github/actions/check-core` |
| Apple | Core | `git fetch --no-tags --depth=1 origin "$BASE_SHA"` and `git diff --exit-code --no-renames --diff-filter=MDT "$BASE_SHA" HEAD -- adapters/ito-sqlite/migrations/` on PRs and existing branches with a base |
| Apple | Core | `./tools/check.sh` |
| Apple | Core | `python3 -B tools/style/check_ignored.py` |
| Apple | Debug | `./tools/check.sh native` |
| Apple | iOS | `./tools/check.sh platform aarch64-apple-darwin --exercise` |
| Apple | iOS | `./tools/check.sh platform aarch64-apple-ios` |
| Apple | iOS | `./tools/check.sh platform aarch64-apple-ios-sim --exercise` |
| Apple | iOS | `./tools/check.sh mobile aarch64-apple-ios` |
| Apple | iOS | `./tools/check.sh mobile aarch64-apple-ios-sim --exercise` |
| Apple | Debug and iOS | `ccache --show-stats` after native work |
| Windows Release | Workspace and contracts | `python -X utf8 -B tools/check.py native --release` becomes the two commands below |
| Windows Release | Workspace | `python -X utf8 -B tools/check.py windows-files local` |
| Windows Release | Workspace | `python -X utf8 -B tools/check.py windows-files admin` |
| Windows Release | Workspace and contracts | `python -X utf8 -B tools/windows/native_cache.py report` |

Apple core took 30:11, native Debug 26:52 and the three store steps
7:45. Device and simulator engine checks took 4:18 and 9:01. Total Apple
time including setup and cleanup was 79:35. Install the original three
Rust targets on the iOS job. Each native job prepares its own locked
dependencies and compiler cache. The three store steps follow platform
scope, the two engine steps follow native scope. Drafts still omit Apple.
Manual and main native runs keep the independent `./tools/check.sh native --release`.

## Windows workloads

Both use LF checkout and `RUST_TEST_THREADS=1`. Load `. ./tools/windows/msvc.ps1`
before each check. Windows Release previously took 30:39. The profile
binary took 375.15 s, local and elevated file checks 173 and 4 s.
Together those account for 552.15 s. The contract binaries took 315.01
and 240.54 s, or 555.55 s. Build costs and smaller tests are additional.

```powershell
python -X utf8 -B tools/check.py native --release --windows-suite workspace
python -X utf8 -B tools/check.py native --release --windows-suite contracts
```

The [CLI test](../../tools/native/test_windows_suites.py) compares the
exact command lists including arguments, repeats and the paths to the
products of each build. The combined calls equal the full check plus
a second copy of the common setup and audits.

| Former single invocation | New owner |
|---|---|
| Pinned sources, `rustc -vV`, MSVC configuration, locked offline ABI example build | Both |
| Compile audit, `cmake --build … --target ito_lt_checks`, dependency audit | Both |
| `linkage.py` against ABI with bridge bundle, archive and three peer probes, then execute ABI | Both |
| `ctest --show-only=json-v1`, `ctest --output-on-failure --no-tests=error --parallel 1` | Workspace |
| `cargo test` for each of `ito-lt-sys`, `ito-libtorrent`, `ito-profile` including doctests and their separate `--ignored --list` checks | Workspace |
| `cargo metadata` and `cargo run` for every profile example | Workspace |
| Driver-free `restart_fixture` build and isolation before building native contracts | Contracts |
| `cargo test --no-run` for `libtorrent` and `libtorrent_peer`, compilation audit and both managed PE checks | Contracts |
| Both contract binaries with `--test-threads=1` and a separate `--ignored --list` | Contracts |

Neither job consumes build products from the other. Scope both Boost and
compiler keys to the job, including fallback prefixes. Linux retains its
existing cache policy. Both modes keep the unsplit local command available.
No Linux, Android or other platform invocation changed.

## Windows AddressSanitizer

On 2027-01-02 the [single job](https://github.com/open-amu/ito/actions/runs/53270758506/job/164974919580)
on ea886e44 reached the 90-minute deadline. Startup through the first profile test
took 12:37. The 416 profile tests took 40:42. Only 198 of 246 libtorrent tests
finished in the remaining time. The peer contracts and examples had yet to run.
The [earlier pass](https://github.com/open-amu/ito/actions/runs/53256159267/job/164924458190)
took 85:45, including 27:54 for the profile and 26:29 plus 8:48 for the contracts.

Previously one job ran `python -X utf8 -B tools/check.py native --release --sanitizer address`.
Use the same [allocation](#windows-workloads) as Release for the two independent jobs.

```powershell
python -X utf8 -B tools/check.py native --release --sanitizer address --windows-suite workspace
python -X utf8 -B tools/check.py native --release --sanitizer address --windows-suite contracts
```

Each still loads the MSVC shell and runs `python -X utf8 -B tools/windows/native_cache.py report`.
Keep the original 90 minutes, single test thread, ASan flags, build and PE audits.
The file checks remain in plain Release. The new gate test first failed on missing
`windows_address_workspace`. The CLI refused the first split invocation with exit 2.
Require each receipt for manual and main runs in Windows scope and both skip results
outside it. Only the trigger and ref can add the full-run requirement.

## Evidence of failure

The original [gate](../../tools/native/test_gate.py) had no `windows_workspace`
result. The original CLI rejected `--windows-suite` with exit code 2.
Restoring objects by a shared prefix matched both Windows Release caches
and all three Apple caches. A false draft exemption also passed on a
ready pull request. Verify all five job reports, each section, the draft
event and both cache namespaces. Reject missing, cancelled, skipped or
failed required checks, and require an explicit skip outside the plan.
[Workflow tests](../../tools/native/test_workflow.py) bind the commands
to the same guards and outputs the gate consumes.

## Descriptor pressure

The [first split run](https://github.com/open-amu/ito/actions/runs/53210566617/job/164778265359)
lost the pause child's completion marker. The Linux x64 sanitizer failed
its own `pipe(fds)` check under real descriptor exhaustion and exited
with status zero. The marker caught it. On isolated Linux arm64, GCC 12
reported an invalid virtual pointer in a C++ future on trial 10. In a
second diagnostic series, all 40 first completions preceded the first
live sample. Seven runs failed virtual call checks in futures or shared
pointers. These reports alone do not establish a product lifetime error.

Keep both points in the [CI fixture](../../crates/ito-profile/src/coordinator/tests/root/descriptors.rs).
The first completion can overlap native startup, so use the same audited
startup child as for the other two exhaustion tests. Its initial registration
check failed on the missing third case. Keep the existing UBSan pause test
instrumented and require a current sample from this writer before exhausting
descriptors. Both cases exercise real `EMFILE` at a soft limit of at most
256. Each checks the obstacle, original writer, seal, receipt, duplicate
pause and clean close. Neither needs a sleep or a longer deadline.

Run the two pause cases 100 times with each of the Linux UBSan and plain
test runners. All 400 child checks passed on arm64. All seven descriptor
tests passed together under the UBSan runner. The early child still runs
in the ordinary instrumented binary in the address sanitizer job.
