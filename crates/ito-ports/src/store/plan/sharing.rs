//! A sharing setting consumes a fresh checkpoint serial. An older sample
//! cannot authorize a second transition during the same writer lifetime.

use super::{CommitPlan, Write};
use crate::{
    checkpoint::{Checkpoint, MeterBaseline},
    sharing::{SharingAction, SharingDirective},
    store::History,
};
use ito_domain::{Desired, DomainError, SelectionProgress, SharingPolicy, Task};

impl CommitPlan {
    /// Store a host policy without granting any external action. Changes
    /// during recheck must wait for the replacement picker to be sealed.
    pub fn configure_sharing(
        task: &Task,
        snapshot: Checkpoint,
        policy: SharingPolicy,
    ) -> Result<Self, DomainError> {
        if task.rechecking() {
            return Err(DomainError::NotReady);
        }
        Self::sharing(
            task,
            snapshot.progress()?,
            snapshot,
            SharingDirective::Configure(policy),
        )
    }

    /// Evaluate a verified sample and propose the corresponding absolute
    /// setting. Only the sharing transaction may grant this send.
    pub fn authorize_sharing(
        history: History,
        task: &Task,
        snapshot: Checkpoint,
        policy: SharingPolicy,
    ) -> Result<Self, DomainError> {
        let (action, progress) = SharingAction::propose(history, task, &snapshot, &policy)?;
        Self::sharing(
            task,
            progress,
            snapshot,
            SharingDirective::Authorize(policy, action),
        )
    }

    fn sharing(
        task: &Task,
        progress: SelectionProgress,
        snapshot: Checkpoint,
        directive: SharingDirective,
    ) -> Result<Self, DomainError> {
        // Shutdown can drain a running task, but it cannot issue a
        // sharing setting from that same terminal observation.
        if task.desired() == Desired::Run
            && matches!(snapshot.baseline(), MeterBaseline::Drained(_))
        {
            return Err(DomainError::NotReady);
        }
        let next = task.checkpoint(
            snapshot.binding(),
            snapshot.selection().key(),
            snapshot.serial(),
            progress,
        )?;
        Ok(Self::update(
            task,
            next,
            Write::Sharing(snapshot.into(), directive),
        ))
    }
}
