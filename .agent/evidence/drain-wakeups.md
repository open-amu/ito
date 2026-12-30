# File drain wakeups

2026-12-30, macOS arm64, debug. Baseline `32e7705d` while the managed call changes
were in CI. See the [decision](../decisions/drain-wakeups.md).

- [Returning only the drain slot](../../crates/ito-runtime/src/scheduler/tests/drain.rs)
  left the waiting retirement asleep until the watchdog reported `Err(Timeout)`
  instead of `Ok(())`. The parent urgent request was still charged. The same ordering
  now wakes the waiter. Tests cover release before waiting, timeout with a live
  borrower, unwind and both scheduler seal paths. A wake reserves nothing.
- A second task [holds the workspace during urgent release](../../tests/contracts/selection/checkpoint/shutdown/retirement/contention.rs)
  before the root check or just after flushing. The refused worker returns every
  scheduler permit. Releasing the other task before waiting avoids a missed wake.
  The original driver records exactly one pause, flush and close across the retry.
- At `8e6bb4d1`, a new task created during driver close consumed the execution number
  from preflight and caused `Storage(StalePlan)` despite an unchanged task. The same
  contract now commits with a fresh number and one close. All 20 retirement cases pass.
- [Eight real sessions](../../crates/ito-profile/src/session/retirement/tests.rs)
  stopped at the entrance to retirement. Two zero-timeout shutdown calls kept all
  executions, claims and the process lock. After release the same coordinator finished
  and repeated shutdown reported clean. Reopening with the old client alive showed
  one new generation per task, unchanged intent and selection and the same files.
  The strengthened lock and root checks passed in three consecutive native runs.
- The isolated [ninth task](../../tests/contracts/libtorrent/profile/capacity.rs)
  still used the original ten-second close deadlines. Earlier [Windows measurements](windows-exit-proof.md)
  motivated the change. Local tests do not establish a Windows timing result.

## Idle close diagnostic

Both macOS arm64 release runs used `./tools/check.sh network capacity --profile idle`
alone with no peer or logical payload writes. One creation and ten reopens per group,
two idle seconds each. Elapsed milliseconds include dropping client and profile after
clean shutdown. CPU is a percentage of one core during idle. Interpolated p95.

| Commit | Tasks | Close p50 | Close p95 | Close max | Idle CPU p50 | Idle CPU p95 |
|---|---:|---:|---:|---:|---:|---:|
| `8e6bb4d1` | 1 | 107.780 | 116.788 | 119.033 | 0.355% | 0.383% |
| `8e6bb4d1` | 8 | 600.689 | 1652.162 | 2136.485 | 1.816% | 2.045% |
| `eaaf5cf6` | 1 | 108.124 | 112.619 | 113.206 | 0.350% | 0.363% |
| `eaaf5cf6` | 8 | 571.243 | 608.438 | 608.616 | 1.871% | 2.031% |

Both runs use wakeups. The second also refreshes the execution number. All 44 closes
returned to one thread, three descriptors and zero sockets. Each idle sample used less
than 5% of a core. The runs were unpaired and cannot establish a speedup.

SHA-256 of the two JSON lines in each run, including line endings, in commit order:

- `749831b67cd38aec0925b6974c7fea3d4b042d4eafadc75aadd4419130633c4c`
- `b51cad13e317e6035ab2e6dccf8991eab5800d61d937f37affd499f3da638d9a`
