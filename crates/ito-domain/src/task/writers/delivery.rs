//! Only a retired attempt carries a non-execution proof. Only a conflict
//! carries multiple current writers. Removal projects a pending create as
//! superseded while retaining the proof for a possible contradictory reply.

use super::{Writers, conflict::Conflict};
use crate::{
    Attempt, BindingId, Creation, Desired, NonExecutionProof, RejectionCode, TransitionError,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Delivery {
    Pending(Option<(Attempt, NonExecutionProof)>),
    Dispatching(Attempt),
    Uncertain(Attempt),
    Bound(Attempt, BindingId),
    Rejected(Attempt, RejectionCode),
    Quarantined { number: Attempt, conflict: Conflict },
}

impl Writers {
    pub(in crate::task) fn creation(&self, desired: Desired) -> Creation {
        match &self.latest {
            Delivery::Pending(_) => match desired {
                Desired::Run | Desired::Paused => Creation::Ready,
                Desired::Removed => Creation::Superseded,
            },
            Delivery::Dispatching(number) => Creation::Dispatching(*number),
            Delivery::Uncertain(number) => Creation::Uncertain(*number),
            Delivery::Bound(number, id) => Creation::Bound(*number, *id),
            Delivery::Rejected(number, reason) => Creation::Rejected(*number, *reason),
            Delivery::Quarantined { number, conflict } => conflict.creation(*number),
        }
    }

    pub(in crate::task) fn last_attempt(&self) -> Option<Attempt> {
        match self.latest {
            Delivery::Pending(last) => last.map(|(number, _)| number),
            Delivery::Dispatching(number)
            | Delivery::Uncertain(number)
            | Delivery::Bound(number, _)
            | Delivery::Rejected(number, _)
            | Delivery::Quarantined { number, .. } => Some(number),
        }
    }

    pub(super) fn with_delivery(&self, latest: Delivery) -> Self {
        Self {
            latest,
            ..self.clone()
        }
    }

    pub(in crate::task) fn dispatch(&self, number: Attempt) -> Result<Self, TransitionError> {
        let Delivery::Pending(last) = self.latest else {
            return Err(TransitionError::NotReady);
        };
        if last.is_some_and(|(prior, _)| number.get() <= prior.get()) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(self.with_delivery(Delivery::Dispatching(number)))
    }

    pub(in crate::task) fn mark_uncertain(&self, number: Attempt) -> Result<Self, TransitionError> {
        if self.latest != Delivery::Dispatching(number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(self.with_delivery(Delivery::Uncertain(number)))
    }

    fn check_pending(&self, attempt: Attempt) -> Result<(), TransitionError> {
        match self.latest {
            Delivery::Dispatching(number) | Delivery::Uncertain(number) if number == attempt => {
                Ok(())
            }
            _ => Err(TransitionError::UnexpectedAttempt),
        }
    }

    pub(in crate::task) fn bind(
        &self,
        number: Attempt,
        id: BindingId,
    ) -> Result<Self, TransitionError> {
        self.check_pending(number)?;
        self.check_lifetime(id)?;
        Ok(self.with_delivery(Delivery::Bound(number, id)))
    }

    pub(in crate::task) fn reject(
        &self,
        number: Attempt,
        reason: RejectionCode,
    ) -> Result<Self, TransitionError> {
        self.check_pending(number)?;
        Ok(self.with_delivery(Delivery::Rejected(number, reason)))
    }

    pub(in crate::task) fn not_applied(
        &self,
        number: Attempt,
        proof: NonExecutionProof,
    ) -> Result<Self, TransitionError> {
        if self.latest != Delivery::Uncertain(number) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(self.with_delivery(Delivery::Pending(Some((number, proof)))))
    }
}
