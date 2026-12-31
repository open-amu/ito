//! Create delivery and its evidence share one attempt identity.

use super::{CommitPlan, Write};
use ito_domain::{
    Binding, CreateAttempt, CreateOutcome, CreateRejection, DomainError, NonExecution, Task,
};

impl CommitPlan {
    /// Encode the only eligible transition out of the ready state.
    pub fn dispatch(current: &Task, attempt: CreateAttempt) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.dispatch(attempt)?,
            Write::Dispatch(attempt),
        ))
    }

    /// Grant only a successor's first create after an unsent pin refusal.
    /// Revalidate the source in the same transaction as this dispatch.
    pub fn dispatch_returned(
        current: &Task,
        attempt: CreateAttempt,
        manifest: ito_domain::ManifestId,
    ) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.dispatch_returned(attempt, manifest)?,
            Write::Dispatch(attempt),
        ))
    }

    /// Keep the attempt identity for a later read-only lookup.
    pub fn uncertain(current: &Task, attempt: CreateAttempt) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.mark_uncertain(attempt)?,
            Write::Reconcile(attempt),
        ))
    }

    /// Encode newly correlated evidence. A removed intent always requires a stop.
    pub fn bind(current: &Task, binding: Binding) -> Result<Self, DomainError> {
        let (next, action) = current.bind(binding)?;
        Ok(Self::update(current, next, Write::Bind(action)))
    }

    /// Close a rejected action without scheduling another delivery.
    pub fn reject(current: &Task, rejection: CreateRejection) -> Result<Self, DomainError> {
        let next = current.reject_create(rejection)?;
        Ok(Self::update(current, next, Write::Reject(rejection)))
    }

    /// Persist proof of non-execution together with the new action state.
    pub fn not_applied(current: &Task, evidence: NonExecution) -> Result<Self, DomainError> {
        let next = current.confirm_non_execution(evidence)?;
        Ok(Self::update(current, next, Write::NotApplied(evidence)))
    }

    /// Persist the first conflict or any new writer discovered during quarantine.
    pub fn compare_create_outcome(
        current: &Task,
        attempt: CreateAttempt,
        observed: CreateOutcome,
    ) -> Result<Option<Self>, DomainError> {
        Ok(current
            .compare_create_outcome(attempt, observed)?
            .map(|(next, action)| {
                Self::update(current, next, Write::Quarantine { action, observed })
            }))
    }

    /// Freeze an older writer without losing the latest attempt. The write
    /// transaction must verify that this delivery had proof of non-execution.
    pub fn historical_writer(
        current: &Task,
        binding: Binding,
    ) -> Result<Option<Self>, DomainError> {
        Ok(current.historical_writer(binding)?.map(|next| {
            Self::update(
                current,
                next,
                Write::HistoricalWriter(binding, current.desired()),
            )
        }))
    }
}
