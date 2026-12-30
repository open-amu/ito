//! Limit a session to a single call before it must notice newer intent.

use core::{cmp::Reverse, time::Duration};
use ito_domain::ControlVersion;
use ito_ports::control::Progress;

pub mod queue;
mod schedule;
pub use schedule::DriveSchedule;
use schedule::Due;

/// A candidate from the latest task read. The caller still checks authority
/// at the runtime boundary before doing any work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveAction {
    /// Withdraw network access immediately.
    Restrict,
    /// Deliver or inspect a control. Only offer resume when its prerequisites hold.
    Control,
    /// Reconcile this session with durable inventory.
    Recover,
    /// Start a writer for a task that can accept one.
    Dispatch,
    /// Deliver the requested selection.
    Select,
    /// Poll the driver once for transfer progress.
    Observe,
    /// Verify one piece before resuming.
    Recheck,
    /// Save one checkpoint.
    Checkpoint,
    /// Reconcile the upload policy.
    Sharing,
    /// Review network policy. Use [Self::Restrict] to withdraw permission.
    Network,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum DrivePriority {
    Urgent,
    Recover,
    Dispatch,
    Select,
    Observe,
    Maintenance,
}

impl DriveAction {
    fn priority(self) -> DrivePriority {
        match self {
            Self::Restrict | Self::Control => DrivePriority::Urgent,
            Self::Recover => DrivePriority::Recover,
            Self::Dispatch => DrivePriority::Dispatch,
            Self::Select => DrivePriority::Select,
            Self::Observe => DrivePriority::Observe,
            Self::Recheck | Self::Checkpoint | Self::Sharing | Self::Network => {
                DrivePriority::Maintenance
            }
        }
    }
}

/// Scheduling consequence of a completed call. Never authorizes replaying a
/// delivery whose result is unknown. The caller reloads the task for that.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveOutcome {
    /// No unfinished work. Drop the action from the next read unless needed
    /// again. A completed observation can stay on offer for the next round.
    Done,
    /// Another stop page or piece is ready without a delay.
    More,
    /// An unfinished stop, a busy resource or a transient failure needs
    /// backoff. The delay starts at 10 ms and doubles up to one second.
    Retry,
    /// Check this periodic action again after the given interval.
    After(Duration),
}

impl From<Progress> for DriveOutcome {
    fn from(progress: Progress) -> Self {
        match progress {
            Progress::Paging => Self::More,
            // Idle can mean another worker already owns the delivery.
            Progress::Idle | Progress::NotApplied | Progress::Uncertain | Progress::Stopping => {
                Self::Retry
            }
            Progress::SelectionRequired
            | Progress::PauseRequired
            | Progress::Applied
            | Progress::Drained => Self::Done,
        }
    }
}

/// No work is reserved. Discarding a step leaves the session unchanged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveStep {
    /// Execute one call and [record](DriveSchedule::record) its outcome.
    Run(DriveAction),
    /// Wait at most this long. Even zero starts a [new round](DriveSchedule::wake).
    Wait(Duration),
}

/// Arm commit notifications before reading the task, then offer all actions
/// legal for that snapshot, including those waiting on timers. Read again after
/// every call or wake. This decision performs no I/O and advances no timers.
///
/// Transfer waits use the session's transfer waiter for up to 25 ms. Idle waits
/// use the armed commit notification for up to one second. A changed control
/// version resets all timers while preserving the order of tied actions.
pub fn plan_drive(
    schedule: &DriveSchedule,
    control_version: ControlVersion,
    now: Duration,
    transferring: bool,
    ready: &[DriveAction],
) -> DriveStep {
    let mut wait = if transferring {
        Duration::from_millis(25)
    } else {
        Duration::from_secs(1)
    };
    let mut best = None;
    for (action, due) in schedule.candidates(control_version, now, ready) {
        match due {
            Due::Later(delay) => wait = wait.min(delay),
            Due::Now(overdue) => {
                // Keep the first tie in the schedule's rotation, regardless of
                // the order in which the caller discovered the work.
                let rank = (action.priority(), Reverse(overdue));
                if best.is_none_or(|(previous, _)| rank < previous) {
                    best = Some((rank, action));
                }
            }
        }
    }
    best.map_or(DriveStep::Wait(wait), |(_, action)| DriveStep::Run(action))
}

#[cfg(test)]
mod tests;
