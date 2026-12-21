//! A goal, a complete picker and a live writer are independent facts.
//! Eligibility cannot open a network connection or grant disk access.

use crate::{PlanError, checkpoint::completion};
use ito_domain::{
    Binding, Completion, Desired, DomainError, Selection, SharingDecision, SharingGoal,
    SharingStats, Task,
};
use ito_ports::checkpoint::Capture;

/// A single observation for the current binding. Discard it on any
/// change of task, picker or session. No estimate survives as a grant.
///
/// ```
/// use ito_engine::sharing::SharingAssessment;
/// fn ready(value: &SharingAssessment) -> bool { value.eligible() }
/// ```
///
/// ```compile_fail
/// use ito_engine::sharing::SharingAssessment;
/// fn ready(value: &SharingAssessment) -> bool { value.eligible() }
/// fn promote(value: &mut SharingAssessment) { value.ready = true; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharingAssessment {
    completion: Completion,
    decision: SharingDecision,
    stats: SharingStats,
    ready: bool,
}

impl SharingAssessment {
    /// Distinguish wanted files from every piece of the full content.
    pub fn completion(&self) -> Completion {
        self.completion
    }
    /// Hold an unreliable ratio even if the content is complete.
    pub fn decision(&self) -> SharingDecision {
        self.decision
    }
    /// Counters with their original uncertainty. Do not credit this
    /// observation again as a separate transfer.
    pub fn stats(&self) -> &SharingStats {
        &self.stats
    }
    /// Data and policy prerequisites for long-term seeding. A host must
    /// separately authorize uploads and reserve their resource budgets.
    pub fn eligible(&self) -> bool {
        self.ready
    }
}

/// Evaluate a host-provided goal against the same observation as completion.
/// A paused, partially verified or suspect writer must never be advertised
/// as an eligible full seed. No control or change of intent is implied.
pub fn assess(
    task: &Task,
    binding: Binding,
    choice: &Selection,
    capture: &Capture,
    stats: SharingStats,
    goal: &SharingGoal,
) -> Result<SharingAssessment, PlanError> {
    if stats.last_sample().binding != binding
        || stats.last_sample().downloaded_bytes != capture.downloaded_bytes
    {
        return Err(DomainError::StaleSample.into());
    }
    let completion = completion(task, binding, choice, capture)?;
    let decision = goal.evaluate(&stats, Some(completion));
    let ready = decision == SharingDecision::Continue
        && completion.all_verified()
        && !capture.needs_recheck
        && !task.rechecking()
        && task.desired() == Desired::Run
        && task.writers().binding_paused(binding) == Some(false);
    Ok(SharingAssessment {
        completion,
        decision,
        stats,
        ready,
    })
}
