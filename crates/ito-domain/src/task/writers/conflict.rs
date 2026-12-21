//! The first contradictory pair is immutable. Further positive evidence
//! can extend the sorted set of writers without weakening the original hold.

use alloc::{sync::Arc, vec::Vec};

use super::{Delivery, Writers};
use crate::{Attempt, BindingId, CreateOutcome, Creation, DomainError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Conflict {
    recorded: CreateOutcome,
    observed: CreateOutcome,
    ids: Arc<[BindingId]>,
}

impl Conflict {
    fn new(recorded: CreateOutcome, observed: CreateOutcome) -> Option<Self> {
        if recorded.writer() == observed.writer() {
            return None;
        }
        // Distinct identities imply that at least one result has a writer.
        let mut ids: Vec<_> = [recorded.writer(), observed.writer()]
            .into_iter()
            .flatten()
            .collect();
        ids.sort_unstable_by_key(|id| id.get());
        Some(Self {
            recorded,
            observed,
            ids: ids.into(),
        })
    }

    fn extend(&self, observed: CreateOutcome) -> Option<Self> {
        let id = observed.writer()?;
        let index = self
            .ids
            .binary_search_by_key(&id.get(), |key| key.get())
            .err()?;
        let mut ids = self.ids.to_vec();
        ids.insert(index, id);
        Some(Self {
            ids: ids.into(),
            ..*self
        })
    }

    pub(super) fn ids(&self) -> &[BindingId] {
        &self.ids
    }

    pub(super) fn creation(&self, attempt: Attempt) -> Creation {
        Creation::Quarantined {
            attempt,
            recorded: self.recorded,
            observed: self.observed,
        }
    }
}

impl Writers {
    pub(in crate::task) fn quarantine_stops(&self) -> Option<Arc<[BindingId]>> {
        match &self.latest {
            Delivery::Quarantined { conflict, .. } => Some(Arc::clone(&conflict.ids)),
            _ => None,
        }
    }

    pub(in crate::task) fn compare_outcome(
        &self,
        number: Attempt,
        observed: CreateOutcome,
    ) -> Result<Option<Self>, DomainError> {
        if self.last_attempt() != Some(number) {
            return Err(DomainError::UnexpectedAttempt);
        }
        if let Some(id) = observed.writer() {
            self.check_lifetime(id)?;
        }
        let merged = match &self.latest {
            Delivery::Bound(_, id) => Conflict::new(CreateOutcome::Bound(*id), observed),
            Delivery::Rejected(_, code) => Conflict::new(CreateOutcome::Rejected(*code), observed),
            Delivery::Pending(Some((_, proof))) => {
                Conflict::new(CreateOutcome::NotApplied(*proof), observed)
            }
            Delivery::Quarantined { conflict, .. } => conflict.extend(observed),
            Delivery::Pending(None) | Delivery::Dispatching(_) | Delivery::Uncertain(_) => {
                return Err(DomainError::UnexpectedAttempt);
            }
        };
        Ok(merged.map(|conflict| self.with_delivery(Delivery::Quarantined { number, conflict })))
    }
}
