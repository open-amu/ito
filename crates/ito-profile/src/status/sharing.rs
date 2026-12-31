//! Retain the fixed-size intent in each list row. Re-evaluate stop reasons
//! on the same completion and qualified counters as the user's observation.

use super::{Activity, TaskBlocker, TaskView, WaitReason};
use crate::{
    Completion, Desired, SharingCondition, SharingDecision, SharingGoal, SharingPolicy,
    SharingTotals,
};
use ito_domain::SharingEnd;
use ito_ports::sharing::SharingIntent;

/// Uploads are independent of the download activity. A reason to stop
/// does not prove that queued sends have drained.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum UploadState {
    /// No uploads requested.
    #[default]
    Disabled,
    /// Paused by the application.
    Paused,
    /// No further grants after removal.
    Removed,
    /// Waiting for the writer, its observation or its next network review.
    Pending,
    /// Waiting with the download.
    Waiting(WaitReason),
    /// Resolve the same obstacle as the download.
    Blocked(TaskBlocker),
    /// Only an incomplete selection is eligible for this policy.
    Complete(Completion),
    /// The writer confirmed permission. See the live traffic for rate and peers.
    Active,
    /// The application chose an immediate stop.
    ManualStop,
    /// A sufficient condition was met. Several alternatives may be true.
    Reached(SharingCondition),
    /// All conditions in the requested conjunction were met.
    AllReached,
    /// Review the counter gap and choose another goal.
    HoldForRatio,
}

/// Policy at the displayed control version and evidence at this revision.
/// A replayed change can predate the oldest remaining sample.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SharingView {
    pub(super) intent: SharingIntent,
    /// Current sample or the last checked seal. Absent when unavailable.
    pub totals: Option<SharingTotals>,
    /// Reason for sharing or holding. This view grants no authority.
    pub state: UploadState,
}

impl SharingView {
    /// The requested policy survives pause, retirement and restore.
    pub fn policy(self) -> SharingPolicy {
        self.intent.policy()
    }

    pub(crate) fn merge(&mut self, recorded: Self) {
        self.intent = recorded.intent;
        if matches!(
            recorded.state,
            UploadState::Reached(_) | UploadState::AllReached
        ) {
            self.state = recorded.state;
        }
        self.totals = self.totals.or(recorded.totals);
    }
}

impl From<SharingEnd> for UploadState {
    fn from(value: SharingEnd) -> Self {
        match value {
            SharingEnd::Reached(term) => Self::Reached(term),
            SharingEnd::AllReached => Self::AllReached,
        }
    }
}

impl TaskView {
    pub(super) fn upload_state(&self) -> UploadState {
        let current = self.status.sharing;
        let completion = self.record.completion();
        let policy = current.policy();
        if policy == SharingPolicy::Disabled {
            return UploadState::Disabled;
        }
        if self.record.desired == Desired::Removed {
            return UploadState::Removed;
        }
        if matches!(
            current.state,
            UploadState::Reached(_) | UploadState::AllReached
        ) {
            return current.state;
        }
        let goal = match policy {
            SharingPolicy::Disabled => return UploadState::Disabled,
            SharingPolicy::DuringDownload(goal) => {
                if let Some(done) = completion.filter(|v| v.wanted_complete()) {
                    return UploadState::Complete(done);
                }
                goal
            }
            SharingPolicy::Seed(goal) => {
                if !completion.is_some_and(Completion::all_verified) {
                    return UploadState::Pending;
                }
                goal
            }
            SharingPolicy::Always(goal) => goal,
        };
        if let Some(reason) = stopped(&goal, current.totals, completion) {
            return reason;
        }
        if self.record.desired == Desired::Paused {
            return UploadState::Paused;
        }
        match self.status.activity {
            Activity::Waiting(reason) => UploadState::Waiting(reason),
            Activity::Blocked(cause) => UploadState::Blocked(cause),
            Activity::Transferring | Activity::Sharing if current.state == UploadState::Active => {
                UploadState::Active
            }
            Activity::Starting
            | Activity::Stopping
            | Activity::Checking(_)
            | Activity::Idle
            | Activity::Sharing
            | Activity::Transferring => UploadState::Pending,
        }
    }
}

fn stopped(
    goal: &SharingGoal,
    totals: Option<SharingTotals>,
    completion: Option<Completion>,
) -> Option<UploadState> {
    if goal == &SharingGoal::MANUAL_STOP {
        return Some(UploadState::ManualStop);
    }
    let totals = totals?;
    match goal.evaluate_totals(totals, completion) {
        SharingDecision::HoldForRatio => Some(UploadState::HoldForRatio),
        SharingDecision::Stop => goal.reached(totals, completion).map(Into::into),
        SharingDecision::Continue | SharingDecision::Unknown => None,
    }
}

#[cfg(test)]
mod tests;
