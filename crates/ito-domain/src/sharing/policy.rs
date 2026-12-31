//! The transfer phase decides which policy applies. Merely setting a goal
//! never enables uploads or proves current authorization.

use super::{SharingDecision, SharingGoal, SharingStats, SharingTotals};
use crate::{Binding, Completion, Desired, Task};

/// A host policy, independent of the user's run intent. Apply updates by
/// reconciling the physical upload setting on the original binding.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SharingPolicy {
    /// No protocol uploads, including on a previously shared transfer.
    #[default]
    Disabled,
    /// Permit verified pieces only until the selected content is complete.
    DuringDownload(SharingGoal),
    /// Require every piece of the entire torrent before sharing.
    Seed(SharingGoal),
    /// Permit verified pieces during transfer and after completion.
    Always(SharingGoal),
}

impl SharingPolicy {
    /// Gate an already authenticated sample. The transaction still needs
    /// current ownership and a fresh checkpoint for each physical setting.
    pub fn enabled(
        &self,
        task: &Task,
        binding: Binding,
        stats: &SharingStats,
        completion: Completion,
        needs_recheck: bool,
    ) -> bool {
        task.desired() == Desired::Run
            && !task.is_frozen()
            && !task.rechecking()
            && task.writers().binding_paused(binding) == Some(false)
            && stats.last_sample().binding == binding
            && !needs_recheck
            && self.permits(stats, completion)
    }

    /// Check a single verified picker sample. The caller must still check
    /// intent, writer identity, resource budgets and suspect pieces.
    pub fn permits(&self, stats: &SharingStats, completion: Completion) -> bool {
        self.permits_totals(stats.totals(), completion)
    }

    /// Reassess an observed sender on picker progress. Totals alone
    /// never authorize a new send or establish the writer's identity.
    pub fn permits_totals(&self, totals: SharingTotals, completion: Completion) -> bool {
        let goal = match self {
            Self::Disabled => return false,
            Self::DuringDownload(goal) if !completion.wanted_complete() => goal,
            Self::Seed(goal) if completion.all_verified() => goal,
            Self::Always(goal) => goal,
            Self::DuringDownload(_) | Self::Seed(_) => return false,
        };
        match goal.evaluate_totals(totals, Some(completion)) {
            // A lower bound may still advance toward an absolute threshold.
            // An unreliable ratio is a separate, mandatory suspension.
            SharingDecision::Continue | SharingDecision::Unknown => true,
            SharingDecision::Stop | SharingDecision::HoldForRatio => false,
        }
    }
}
