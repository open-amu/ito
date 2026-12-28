//! Notifications may start a new round, but only a new intent may erase retry delays.

use super::{ControlVersion, DriveAction, DriveOutcome, DrivePriority, Duration};

/// Keep one schedule per live session and use a single monotonic time origin.
/// Dropping the schedule forgets local timers without cancelling any work.
///
/// ```
/// use ito_domain::ControlVersion;
/// use ito_engine::drive::{DriveAction, DriveOutcome, DriveSchedule};
/// use core::time::Duration;
/// let mut schedule = DriveSchedule::default();
/// schedule.record(ControlVersion::INITIAL, DriveAction::Control, DriveOutcome::Retry, Duration::ZERO);
/// schedule.wake();
/// ```
///
/// A wake cannot discard the individual retry delays.
///
/// ```compile_fail
/// use ito_engine::drive::DriveSchedule;
/// let mut schedule = DriveSchedule::default();
/// schedule.turns = DriveSchedule::default().turns;
/// ```
pub struct DriveSchedule {
    control_version: ControlVersion,
    round: Round,
    turns: [ActionTimer; 10],
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Round {
    Start,
    Observed,
    Serviced,
}

impl Round {
    fn permits(self, priority: DrivePriority) -> bool {
        match priority {
            DrivePriority::Urgent
            | DrivePriority::Recover
            | DrivePriority::Dispatch
            | DrivePriority::Select => true,
            DrivePriority::Observe => self == Self::Start,
            DrivePriority::Maintenance => self != Self::Serviced,
        }
    }
}

impl Default for DriveSchedule {
    fn default() -> Self {
        use DriveAction::*;
        Self {
            control_version: ControlVersion::INITIAL,
            round: Round::Start,
            turns: [
                Restrict, Control, Recover, Dispatch, Select, Observe, Recheck, Checkpoint,
                Sharing, Network,
            ]
            .map(ActionTimer::new),
        }
    }
}

impl DriveSchedule {
    /// Record a call against the control version that selected it. Use the
    /// finish time so a slow call cannot consume its own retry interval.
    pub fn record(
        &mut self,
        control_version: ControlVersion,
        action: DriveAction,
        outcome: DriveOutcome,
        finished_at: Duration,
    ) {
        if self.control_version != control_version {
            self.control_version = control_version;
            self.round = Round::Start;
            for turn in &mut self.turns {
                *turn = ActionTimer::new(turn.action);
            }
        }
        self.round = match action.priority() {
            DrivePriority::Urgent
            | DrivePriority::Recover
            | DrivePriority::Dispatch
            | DrivePriority::Select => self.round,
            DrivePriority::Observe => Round::Observed,
            DrivePriority::Maintenance => Round::Serviced,
        };
        if let Some(index) = self.turns.iter().position(|turn| turn.action == action) {
            let turn = &mut self.turns[index];
            turn.finished_at = finished_at;
            turn.backoff = turn.backoff.next(outcome);
            // The last call loses the next tie, even at the very same instant.
            self.turns[index..].rotate_left(1);
        }
    }

    /// Begin the next round after a wait or notification. Preserve all deadlines.
    pub fn wake(&mut self) {
        self.round = Round::Start;
    }

    pub(super) fn candidates(
        &self,
        control_version: ControlVersion,
        now: Duration,
        ready: &[DriveAction],
    ) -> impl Iterator<Item = (DriveAction, Due)> {
        let fresh = self.control_version != control_version;
        self.turns.iter().filter_map(move |turn| {
            let action = turn.action;
            if !ready.contains(&action) {
                return None;
            }
            if fresh {
                return Some((action, Due::Now(Duration::ZERO)));
            }
            let mut due = turn.due(now);
            if !self.round.permits(action.priority()) && matches!(due, Due::Now(_)) {
                // Only unfinished work can require another round immediately.
                if matches!(turn.backoff, Backoff::Done) {
                    return None;
                }
                due = Due::Later(Duration::ZERO);
            }
            Some((action, due))
        })
    }
}

pub(super) enum Due {
    Now(Duration),
    Later(Duration),
}

struct ActionTimer {
    action: DriveAction,
    finished_at: Duration,
    backoff: Backoff,
}

impl ActionTimer {
    fn new(action: DriveAction) -> Self {
        Self {
            action,
            finished_at: Duration::ZERO,
            backoff: Backoff::After(Duration::ZERO),
        }
    }

    fn due(&self, now: Duration) -> Due {
        // Compare intervals so even the longest possible wait cannot overflow
        // an absolute deadline.
        let elapsed = now.saturating_sub(self.finished_at);
        let delay = match self.backoff {
            Backoff::Done => Duration::ZERO,
            Backoff::After(delay) | Backoff::Retry(delay) => delay,
        };
        match elapsed.checked_sub(delay) {
            Some(overdue) => Due::Now(overdue),
            None => Due::Later(delay.saturating_sub(elapsed)),
        }
    }
}

#[derive(Clone, Copy)]
enum Backoff {
    Done,
    After(Duration),
    Retry(Duration),
}

impl Backoff {
    fn next(self, outcome: DriveOutcome) -> Self {
        const CAP: Duration = Duration::from_secs(1);
        match outcome {
            DriveOutcome::Done => Self::Done,
            DriveOutcome::More => Self::After(Duration::ZERO),
            DriveOutcome::After(delay) => Self::After(delay),
            DriveOutcome::Retry => match self {
                Self::Done | Self::After(_) => Self::Retry(Duration::from_millis(10)),
                Self::Retry(delay) => Self::Retry(delay.checked_mul(2).unwrap_or(CAP).min(CAP)),
            },
        }
    }
}
