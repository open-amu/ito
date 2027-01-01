# Linux replay scheduling

2026-12-31 UTC. Diagnostics for [scheduling CI](../decisions/linux-replays.md),
not a release performance measurement.

## Job limits

At `9cdbeae6` in [52895028264](https://github.com/open-amu/ito/actions/runs/52895028264)
Linux x64 ran the usual check and then repeated the suites in order on
XFS, ext4 and Btrfs. [Core](https://github.com/open-amu/ito/actions/runs/52895028264/job/163756099886)
reached 60 minutes during SQLite tests on Btrfs.
[Native debug](https://github.com/open-amu/ito/actions/runs/52895028264/job/163756191833)
reached 45 minutes in the last libtorrent suite. No assertion failure
preceded either cancellation. Elapsed seconds reported by the harnesses:

| Test binary | Ordinary | XFS | ext4 | Btrfs |
|---|---:|---:|---:|---:|
| SQLite, 469 cases | 588.87 | 583.60 | 584.28 | cancelled |
| Selection, 192 | 129.59 | 129.79 | 127.94 | never reached |
| Profile, 298 | 364.64 | 347.07 | 320.25 | 339.58 |
| Contracts and peer, 268 + 70 | 252.02 | 250.07 | 248.14 | cancelled |

## Local checks

Same isolated Linux arm64 Btrfs environment with loopback and no external
route. Debug builds from `9cdbeae6`, Rust 1.99.1, Python 3.11.16.
No privileged mount operation here. On the original serial
`./tools/check.sh native --mounted-data` the three long binaries
reported 273.45, 170.35 and 38.52 seconds. With only the
[overlap](../../tools/native/check.py) they reported 207.20, 183.66
and 37.84 seconds. Both long groups started before either finished.
Both runs passed 911 Rust cases, 18 CTests, both artifact checks and
the managed example. Build caches differed. Do not compare total times.

The [harness tests](../../tools/native/test_replay.py) first failed to
import the runner. After extracting the serial loop, the two starts
failed to meet at a barrier. The tests now require both completions
and reject failure or an ignored test on either side.
The [workflow tests](../../tools/native/test_workflow.py) first found
no matrix or single-volume selection. The [gate](../../tools/native/test_gate.py)
accepted a missing replay. It now requires a successful matrix even when
all optional jobs are skipped. The layout check requires all three
filesystems, prebuilt tests and an unrestricted native pass.

## Debug builds

On the same private Btrfs, running the full SQLite unit binary and the
selection contract alone at `9cdbeae6` took 417.04 and 90.74 seconds.
Changing only the [workspace build setting](../../.cargo/config.toml)
gave 341.99 and 75.46 seconds. The two recompilations before the tests
took 21.54 and 21.22 seconds. These are single observations in isolation.

For each workspace inspect the compiler artifacts of
`cargo test --offline --locked --no-run --message-format=json-render-diagnostics`
with `-p ito-sqlite --lib` or `--manifest-path tests/Cargo.toml --test selection`.
The bundled library had optimization level 0 instead of 2 in both.
With the change, `libsqlite3_sys` had level 2. The adapter and
`rusqlite` had level 0. All three kept debug assertions, overflow
checks and full debug information. The writer tests checked WAL,
FULL synchronous writes, foreign keys and the linked SQLite build.

A macOS arm64 verbose build of the same unit test with
`CC_ENABLE_DEBUG_OUTPUT=1` showed `-O2`, debug information and
`SQLITE_ENABLE_API_ARMOR` on the SQLite C source. In the isolated
Linux build, with this setting alone and the old serial order, the
three native suites reported 258.39, 138.96 and 33.49 seconds.
All 911 Rust cases and 18 CTests passed again. Keep the two
long groups independent during replay.

## Asynchronous loop release

At `6c742388` on Linux x64, [XFS](https://github.com/open-amu/ito/actions/runs/52959986029/job/163970305688)
kept the same disk sequence across a lazy unmount. Both lock checks
passed. After a successful detach request and settle, the backing file
still existed. The log identifies neither the last reader nor the later
removal time. No contract had run on the volume yet.

[Controlled replay](../../tools/ci/test_loop_detach.py) of the shell
function with an empty queue and the original mapping still present
failed with `is still attached`. A failed detach was sent twice during
cleanup. An edit to the new observer alone also missed native CI.
The controlled checks cover delayed release, a lost reply, slot reuse,
missing sysfs, an unreadable mapping, a failed settle and the deadline
at exactly ten seconds including settle. An ambiguous attach reached
image removal. A vanished sysfs attribute raised ENODEV. Retain the
former image and require fresh proof of absence for the latter. The same 41 CI, selection and
workflow tool tests passed on macOS arm64 and isolated Linux arm64.
They require no block devices. Actual remounts remain Linux x64 CI work.

## Native replay and WAN verification

At `eea55c6d`, the [debug job](https://github.com/open-amu/ito/actions/runs/52987760975/job/164062697623)
started at 15:09:30 UTC. Ordinary checks finished at 15:30:53.
XFS, ext4 and Btrfs passed by 15:52:09. Discovery and DHT/PEX ran.
WAN verification was cancelled at 15:54:42 at the job limit.
There was no failed assertion. The previous gate accepted a missing
native replay job. Workflow and preparation tests first failed on
the absent job and missing `prepare_replay` function.
[Gate tests](../../tools/native/test_gate.py) require the same scope for
native builds and replay. [Tool tests](../../tools/native/test_replay.py)
compare the exact four target lists and reject mixed preparation and execution.
Keep 45 minutes per job and retain all three full mounted checks.

## Address sanitizer

On Linux x64 at `db778acf`, the [45-minute job](https://github.com/open-amu/ito/actions/runs/53181929237/job/164687446316)
ended after 188 of 288 contract cases. No assertion or sanitizer failure
preceded cancellation. Compare [the previous run](https://github.com/open-amu/ito/actions/runs/53166064462/job/164637489865)
at `2034f30d` on 2027-01-01.

| Work | Earlier | Later |
|---|---:|---:|
| Compiler cache hits of 441 calls | 433 | 168 |
| Job start to profile test start | 4:21 | 15:49 |
| Profile unit tests | 802.45 s | 823.48 s |
| Contract binary alone | 1,227.76 s | cancelled after 930 s |

The [first test](../../tools/native/test_replay.py) failed at the start
barrier. Both processes now start before either must finish. Failed and
ignored cases in either group still fail the run. All 45 overlap, gate,
descriptor and workflow cases passed on macOS and isolated Linux arm64.

## Isolated reconnection

Both native Linux jobs at [`e346964b`](https://github.com/open-amu/ito/actions/runs/53190317010)
hit the 180 s limit on the plain suite. All eight transfer samples were present.
Timeout reports retain no final link results, so they cannot identify one missing case.
The address sanitizer suite passed in 25:58 on that revision.

Time the Debug peer binary on isolated Linux arm64 with `isolated_wan --test-threads=1 --nocapture`.
Capture elapsed time on the test result line. Compare the interval from the first
[reconnection](../../tests/contracts/libtorrent_peer/wan/managed/reconnect.rs) output line to
`managed_reconnect=passed`. This interval excludes setup and is a lower bound.

| Public cases | Output to confirmation | All 37 cases |
|---|---:|---:|
| Serial | 36.62 s | 149.28 s |
| Two groups of four | 10.33 s | 123.50 s |

The start barrier failed on the serial loop with `four independent cases: Timeout`.
The first parallel trial blocked on an empty replacement socket. Set nonblocking
mode before checking the queue. Prebind every endpoint in each group to avoid
reusing a withdrawn address. The private cases and namespace checks stay serial.
Both Debug and Release passed `./tools/check.sh network wan --unshaped` with
the original deadline. Hosted delay, loss and gateway checks run separately.
