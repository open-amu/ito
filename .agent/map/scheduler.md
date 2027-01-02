# Scheduler and budgets

## Entry

- Managed sessions: [admission](../../crates/ito-profile/src/coordinator/admission.rs) and [slots](../../crates/ito-profile/src/coordinator/slots.rs)
- [Queue policy](../../crates/ito-engine/src/drive/queue.rs), [coordinator turns](../../crates/ito-profile/src/coordinator/queue.rs) and [writer observations](../../crates/ito-profile/src/session/pressure.rs)
- Session decisions: [drive.rs](../../crates/ito-engine/src/drive.rs) (`plan_drive`), [drive/schedule.rs](../../crates/ito-engine/src/drive/schedule.rs) (`DriveSchedule`)
- [scheduler.rs](../../crates/ito-runtime/src/scheduler.rs) (`Scheduler::new`, `usage`), [scheduler/limits.rs](../../crates/ito-runtime/src/scheduler/limits.rs) (`Limits`)
- Lanes and accounting: [scheduler/ledger.rs](../../crates/ito-runtime/src/scheduler/ledger.rs), [scheduler/permit.rs](../../crates/ito-runtime/src/scheduler/permit.rs)
- Special ledgers: [scheduler/playback.rs](../../crates/ito-runtime/src/scheduler/playback.rs), [scheduler/tracker.rs](../../crates/ito-runtime/src/scheduler/tracker.rs), [scheduler/cadence.rs](../../crates/ito-runtime/src/scheduler/cadence.rs), [scheduler/admission.rs](../../crates/ito-runtime/src/scheduler/admission.rs)

## Owns

One schedule per live session decides the next call or wait. The host supplies eligible
actions and monotonic time, performs the call, records the outcome and reads again.

One budget per open profile for messages, bytes and concurrent calls per instance, shared by
every entry. It has no threads. All capacity requests return without waiting.
Live [retirements](../../crates/ito-runtime/src/checkpoint/retirement.rs) can wait separately
after a refusal of the single file workspace at root check or final drain. The
[permit](../../crates/ito-runtime/src/scheduler/permit.rs) returns it under the ledger
mutex and signals the same condition used for shutdown. Always retest the relevant
predicate. A slot return cannot complete a profile drain with messages outstanding.
See [why](../decisions/drain-wakeups.md) and the [race tests](../../crates/ito-runtime/src/scheduler/tests/drain.rs).

## Must not break

- Arm commit notifications before rereading. A notification starts a round without
  shortening any retry. A changed control version resets the timers.
- Withdrawal of network access and control can interrupt the round between calls.
  Observe once and take one maintenance turn per round. Oldest deadlines win and ties rotate.
- A live writer [retries transient reads](../../crates/ito-profile/src/reading.rs)
  on its original driver. A busy or stale read cannot prove closure or authorize a replay.
- A stop page continues immediately. An unfinished stop, busy resource or failed call backs off.
- Rank the next [download sessions](../../crates/ito-domain/src/execution.rs) across all pages.
  A [scan](../../crates/ito-profile/src/coordinator/queue/scan.rs) uses [queue rank](task-management.md)
  only for ordinary ready waiters. Reject a mix of move watermarks and recheck before reservation.
  The [announcement pool](../../crates/ito-profile/src/announce/pool.rs) derives its task
  count from the same limit. Keep one turn per waiting intent or surviving
  delay. Treat both interrupted registration paths as existing obligations. An earlier
  [playback claim](../../crates/ito-profile/src/coordinator/slots/pressure.rs) still
  needs live demand on the scan that receives the slot. Admission rereads each task.
- Use a fresh matching picker observation to withdraw an incomplete writer. An
  increasing payload counter or verified peak restarts the stall clock. Recheck
  both intents, waiter demand and incomplete reader protection before the claim.
  See the [decision](../decisions/session-queue.md).
- Under pressure prefer [idle sessions](../../crates/ito-profile/src/session/hold.rs) after selection completion
  or confirmed pause. A [refused choice](../../tests/contracts/libtorrent/profile/capacity.rs)
  can yield with no effective or outstanding selection. Keep its successor parked until a
  change of intent or reopen. An [unfinished writer held on missing files](../../tests/contracts/libtorrent/profile/capacity/folders.rs)
  can also yield. If its choice was confirmed, retry the inherited group only with space
  available. While the same file blocker remains, [probe](../../crates/ito-profile/src/coordinator/admission/inherited.rs)
  both the base and the [inherited payloads](../../adapters/ito-sqlite/src/selection/inherited.rs).
  A busy read cannot clear the blocker. Drop the temporary pins before normal dispatch.
  Reopening clears old reports and permits [reselection](../../tests/contracts/libtorrent/profile/survivors.rs)
  after a permanently missing payload is refused.
  A [terminal negative scan](../../tests/faults/profile/legacy/recheck/capacity.rs)
  can yield while paused. Its successor waits for changed intent or reopen. An advancing scan
  keeps its session. Recheck reader demand, intent and verification before retirement.
  [Claimed requests](../../crates/ito-profile/src/coordinator/slots/signal.rs) count until join,
  even after reader deregistration. Recount after each scan and clear retry deadlines
  and [reports](../../crates/ito-profile/src/coordinator/parking.rs) on release.
- Serialize all private tracker slots for a writer through peer delivery. A rejected slot or
  a handoff that only closes a route consumes no announcement interval.
- [Intervals and backoff](../../crates/ito-runtime/src/scheduler/tracker/interval.rs) survive
  withdrawal and [re-offering public peers](driver.md). A newer grant with no connections can [renew discovery](../decisions/tracker-renewal.md).
  The [attempt](../../crates/ito-runtime/src/scheduler/tracker/attempt.rs) reserves the slot through handoff.
  At 2,048 [entries](../../crates/ito-runtime/src/scheduler/tracker.rs), replace only an expired,
  idle entry. Otherwise refuse a new address with `Busy` without changing any site result.
- One profile, one scheduler. A second one defeats shutdown and sharing of budgets.
- A full budget returns `Busy`. An impossible reservation returns `OutOfRange`, and waiting cannot help.
- The urgent reserve always fits one removal and one stop.
- Reserve the worst-case reply before calling a driver, and hold it until the reply is handed over.
- No scheduler lock is held across a store or driver call.
- Defaults: 1,024 messages with 64 reserved, 11 MiB for ordinary-size messages with 512 KiB reserved, 32 calls per instance.
  [Large permits](../../crates/ito-runtime/src/scheduler/ledger.rs) still take message and instance slots. At most nine
  can share the byte allowance for one full envelope exchange. Growing past the ordinary ceiling transfers the
  entire charge or leaves the prior reservation intact. Explicit byte budgets have no implicit extension.
- [Metainfo bytes](../../crates/ito-runtime/src/scheduler/metainfo.rs) have a separate shared 100 MiB limit.
  Return them on every exit from create, supply or load, including failed replay.
  A named admission or a [listing](../../crates/ito-runtime/src/files/metainfo.rs) takes
  this whole reservation for exclusivity. Allocate separate display data and slot indexes
  by actual membership, retaining at most one choice's checkpoint.
  [Picker charges](../../crates/ito-runtime/src/checkpoint/budget.rs) include both
  copies of selected counts during conversion to shared storage.

## Tests

- [Drive decisions](../../crates/ito-engine/src/drive/tests.rs) with a controlled monotonic clock
- [limits.rs](../../tests/contracts/limits.rs) and `tests/contracts/limits/`, unit tests in `crates/ito-runtime/src/scheduler/`
- [Stopping](../../tests/contracts/control/stopping.rs) counts SQLite commits under repeated wakeups.
- [Blocked pause](../../tests/contracts/limits/instances/blocked.rs) checks independent stop and file release.
- [Session pressure](../../crates/ito-profile/src/coordinator/tests.rs), [retry deadlines](../../crates/ito-profile/src/coordinator/slots/tests.rs) and [reader demand](../../crates/ito-profile/src/coordinator/parking/tests.rs)
- [Demand under pressure](../../crates/ito-profile/src/playback/tests/queueing.rs),
  [controlled stall](../../crates/ito-profile/src/playback/tests/completion/pressure.rs),
  [late claims](../../crates/ito-profile/src/coordinator/slots/tests/pressure.rs) and
  [killed owners](../../tests/faults/profile/steps/queueing.rs)
