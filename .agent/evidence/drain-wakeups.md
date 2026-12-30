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
