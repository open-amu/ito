//! A sharing setting consumes a fresh checkpoint serial. An older sample
//! cannot authorize a second transition during the same writer lifetime.

use super::{CommitPlan, Write};
use crate::{
    checkpoint::Checkpoint,
    sharing::{SharingAction, SharingDirective},
    store::History,
};
use ito_domain::{DomainError, SharingPolicy, Task};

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
        Self::sharing(task, snapshot, SharingDirective::Configure(policy))
    }

    /// Evaluate a verified sample and propose the corresponding absolute
    /// setting. Only the sharing transaction may grant this send.
    pub fn authorize_sharing(
        history: History,
        task: &Task,
        snapshot: Checkpoint,
        policy: SharingPolicy,
    ) -> Result<Self, DomainError> {
        let action = SharingAction::propose(history, task, &snapshot, &policy)?;
        Self::sharing(task, snapshot, SharingDirective::Authorize(policy, action))
    }

    fn sharing(
        task: &Task,
        snapshot: Checkpoint,
        directive: SharingDirective,
    ) -> Result<Self, DomainError> {
        let next = task.checkpoint(
            snapshot.binding(),
            snapshot.selection().key(),
            snapshot.serial(),
        )?;
        Ok(Self::update(
            task,
            next,
            Write::Sharing(snapshot.into(), directive),
        ))
    }
}
