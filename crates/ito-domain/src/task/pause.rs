//! Confirmations belong to immutable binding lifetimes. New discoveries
//! immediately invalidate an aggregate pause until they too are confirmed.

use alloc::{sync::Arc, vec::Vec};

use super::{Task, TransitionError};
use crate::{Binding, BindingId};

pub(super) type PausedWriters = Option<Arc<[BindingId]>>;

impl Task {
    /// True only after every known writer has been confirmed paused.
    /// An inherited snapshot cannot attest to the current backend phase.
    pub fn is_paused(&self) -> bool {
        !self.frozen_after_restore
            && self
                .paused_writers
                .as_ref()
                .is_some_and(|paused| paused.len() == self.bindings().count())
    }

    /// Last confirmed state of a known lifetime. Unknown during restore.
    pub fn binding_paused(&self, binding: Binding) -> Option<bool> {
        (!self.frozen_after_restore && self.has_binding(binding))
            .then(|| self.paused_index(binding.id).is_ok())
    }

    fn paused_index(&self, id: BindingId) -> Result<usize, usize> {
        self.paused_writers
            .as_deref()
            .unwrap_or_default()
            .binary_search_by_key(&id.get(), |key| key.get())
    }

    /// A previously authorized action may complete after a change in intent.
    pub fn observed_pause(&self, binding: Binding, paused: bool) -> Result<Self, TransitionError> {
        if self.released || !self.has_binding(binding) {
            return Err(TransitionError::NotReady);
        }
        let mut writers = self.paused_writers.as_deref().unwrap_or_default().to_vec();
        match (self.paused_index(binding.id), paused) {
            (Err(i), true) => writers.insert(i, binding.id),
            (Ok(i), false) => {
                writers.remove(i);
            }
            _ => return Err(TransitionError::NotReady),
        }
        let mut next = self.next_revision()?;
        next.paused_writers = (!writers.is_empty()).then(|| writers.into());
        Ok(next)
    }

    /// Install a complete set without manufacturing one observation per
    /// writer during reconstruction or independent backup verification.
    pub(super) fn load_paused(&mut self, paused: &[Binding]) -> Result<(), TransitionError> {
        let mut ids = Vec::with_capacity(paused.len());
        for &binding in paused {
            if !self.has_binding(binding) {
                return Err(TransitionError::UnexpectedAttempt);
            }
            ids.push(binding.id);
        }
        ids.sort_unstable_by_key(|id| id.get());
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        self.paused_writers = (!ids.is_empty()).then(|| ids.into());
        Ok(())
    }
}
