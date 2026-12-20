//! Each execution keeps its latest delivery, current and historical writers,
//! pause observations and post-restore verification together. A pending call
//! or an unverified backup may hide a writer even when no binding is known.

mod conflict;
mod delivery;
mod pause;

use alloc::sync::Arc;

use super::TransitionError;
use crate::{Binding, BindingId, CreateAttempt, Execution};
use delivery::Delivery;

// Verification is independent of the output claim. Even a snapshot with
// no known writers can be missing a delivery made after the backup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Verification {
    Verified,
    AwaitingSurvey,
}

/// Writer ownership for one execution, including the latest delivery,
/// retired bindings, pause observations and the backup verification barrier.
/// Access through [`Task::writers`](super::Task::writers).
/// An empty set alone cannot prove that an outstanding delivery has no writer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Writers {
    execution: Execution,
    latest: Delivery,
    historical: Option<Arc<[Binding]>>,
    verification: Verification,
    paused: Option<Arc<[BindingId]>>,
}

impl Writers {
    pub(super) fn new(execution: Execution) -> Self {
        Self {
            execution,
            latest: Delivery::Pending(None),
            historical: None,
            verification: Verification::Verified,
            paused: None,
        }
    }

    pub(super) fn execution(&self) -> Execution {
        self.execution
    }

    pub(super) fn inherited(&self) -> bool {
        self.verification == Verification::AwaitingSurvey
    }

    pub(super) fn inherit(&mut self) {
        self.verification = Verification::AwaitingSurvey;
    }

    pub(super) fn verify(&mut self, paused: &[Binding]) -> Result<(), TransitionError> {
        self.replace_paused(paused)?;
        self.verification = Verification::Verified;
        Ok(())
    }

    pub(super) fn has_conflict(&self) -> bool {
        match self.latest {
            Delivery::Quarantined { .. } => true,
            Delivery::Pending(_)
            | Delivery::Dispatching(_)
            | Delivery::Uncertain(_)
            | Delivery::Bound(..)
            | Delivery::Rejected(..) => self.historical.is_some(),
        }
    }

    /// Verified writers from earlier attempts that had been ruled out.
    pub fn historical(&self) -> &[Binding] {
        self.historical.as_deref().unwrap_or_default()
    }

    /// All writers of the latest conflicting attempt, including later discoveries.
    pub fn quarantined(&self) -> &[BindingId] {
        match &self.latest {
            Delivery::Quarantined { conflict, .. } => conflict.ids(),
            Delivery::Pending(_)
            | Delivery::Dispatching(_)
            | Delivery::Uncertain(_)
            | Delivery::Bound(..)
            | Delivery::Rejected(..) => &[],
        }
    }

    // A normal binding and a quarantined set are mutually exclusive.
    fn current(&self) -> Option<(CreateAttempt, &[BindingId])> {
        let (number, ids) = match &self.latest {
            Delivery::Bound(number, id) => (*number, core::slice::from_ref(id)),
            Delivery::Quarantined { number, conflict } => (*number, conflict.ids()),
            _ => return None,
        };
        Some((
            CreateAttempt {
                execution: self.execution,
                number,
            },
            ids,
        ))
    }

    /// Number of verified lifetimes across all attempts.
    pub fn len(&self) -> usize {
        self.current().map_or(0, |(_, ids)| ids.len()) + self.historical().len()
    }

    /// Whether no writer has been identified on any attempt.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Current writers first, then writers of earlier attempts. Each group
    /// is ordered by binding identity, independent of discovery order.
    pub fn bindings(&self) -> impl Iterator<Item = Binding> + '_ {
        self.current()
            .into_iter()
            .flat_map(|(attempt, ids)| ids.iter().map(move |&id| Binding { attempt, id }))
            .chain(self.historical().iter().copied())
    }

    /// Membership requires the complete execution, attempt and lifetime.
    pub fn contains(&self, binding: Binding) -> bool {
        if let Some((attempt, ids)) = self.current()
            && attempt == binding.attempt
        {
            return ids
                .binary_search_by_key(&binding.id.get(), |id| id.get())
                .is_ok();
        }
        self.history_index(binding.id)
            .is_ok_and(|i| self.historical()[i] == binding)
    }

    fn history_index(&self, id: BindingId) -> Result<usize, usize> {
        self.historical()
            .binary_search_by_key(&id.get(), |b| b.id.get())
    }

    fn check_lifetime(&self, id: BindingId) -> Result<(), TransitionError> {
        if self.history_index(id).is_ok() {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(())
    }

    pub(super) fn record_historical(
        &self,
        binding: Binding,
    ) -> Result<Option<Self>, TransitionError> {
        let last = self
            .last_attempt()
            .ok_or(TransitionError::UnexpectedAttempt)?;
        if binding.attempt.number.get() >= last.get()
            || self.current().is_some_and(|(_, ids)| {
                ids.binary_search_by_key(&binding.id.get(), |id| id.get())
                    .is_ok()
            })
        {
            return Err(TransitionError::UnexpectedAttempt);
        }
        let known = self.historical();
        let index = match self.history_index(binding.id) {
            Ok(i) if known[i] == binding => return Ok(None),
            Ok(_) => return Err(TransitionError::UnexpectedAttempt),
            Err(i) => i,
        };
        let mut writers = known.to_vec();
        writers.insert(index, binding);
        Ok(Some(Self {
            historical: Some(writers.into()),
            ..self.clone()
        }))
    }
}
