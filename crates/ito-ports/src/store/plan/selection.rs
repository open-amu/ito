//! Persisting a request and confirming a correlated driver readback use
//! different authorities and never advance the same version twice.

use super::{CommitPlan, Write};
use crate::acceptance::Select;
use ito_domain::{Binding, ConfirmedSelection, DomainError, Selection, Task};

impl CommitPlan {
    /// Propose one complete file set. Requires scoped acceptance with
    /// matching physical reservations and the original content layout.
    pub fn select(
        current: &Task,
        command: Select,
        choice: &Selection,
    ) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.select(command.task, command.expected, choice)?,
            Write::Select(command.request, choice.clone()),
        ))
    }

    /// Reject only the pending version on authoritative non-execution.
    /// Storage must recheck the delivery or the absence of any send grant.
    pub fn selection_rejected(
        current: &Task,
        binding: Binding,
        key: ito_domain::SelectionKey,
        reason: crate::store::SelectionRejection,
    ) -> Result<Option<Self>, DomainError> {
        Ok(current.reject_selection(binding, key)?.map(|next| {
            Self::update(
                current,
                next,
                Write::SelectionRejected(binding, key, reason),
            )
        }))
    }

    /// Only a control transaction matching the original action may apply this
    /// observation. Retire a late reply without changing a newer projection.
    pub fn selection_confirmed(
        current: &Task,
        binding: Binding,
        confirmed: &ConfirmedSelection<'_>,
    ) -> Result<Option<Self>, DomainError> {
        Ok(current.confirm_selection(binding, confirmed)?.map(|next| {
            Self::update(
                current,
                next,
                Write::SelectionConfirmed(binding, confirmed.selection().key()),
            )
        }))
    }
}
