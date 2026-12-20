//! A pause belongs to a verified lifetime. A backup may contain obsolete
//! observations, so they remain hidden until a complete survey replaces them.

use alloc::vec::Vec;

use super::Writers;
use crate::{Binding, BindingId, TransitionError};

impl Writers {
    fn paused_index(&self, id: BindingId) -> Result<usize, usize> {
        self.paused_ids()
            .binary_search_by_key(&id.get(), |key| key.get())
    }

    fn paused_ids(&self) -> &[BindingId] {
        self.paused.as_deref().unwrap_or_default()
    }

    /// True only after at least one writer is known and every writer is
    /// confirmed paused. A new discovery immediately invalidates this result.
    pub fn all_paused(&self) -> bool {
        !self.inherited() && !self.is_empty() && self.paused_ids().len() == self.len()
    }

    /// Last confirmed phase of this lifetime. Unknown on a restored backup.
    pub fn binding_paused(&self, binding: Binding) -> Option<bool> {
        (!self.inherited() && self.contains(binding)).then(|| self.paused_index(binding.id).is_ok())
    }

    pub(in crate::task) fn observe_pause(
        &self,
        binding: Binding,
        paused: bool,
    ) -> Result<Self, TransitionError> {
        if !self.contains(binding) {
            return Err(TransitionError::NotReady);
        }
        let mut ids = self.paused_ids().to_vec();
        match (self.paused_index(binding.id), paused) {
            (Err(i), true) => ids.insert(i, binding.id),
            (Ok(i), false) => {
                ids.remove(i);
            }
            _ => return Err(TransitionError::NotReady),
        }
        Ok(Self {
            paused: (!ids.is_empty()).then(|| ids.into()),
            ..self.clone()
        })
    }

    // Reconstruction validates identities even if the snapshot is inherited
    // and its observations cannot yet be trusted.
    pub(in crate::task) fn replace_paused(
        &mut self,
        paused: &[Binding],
    ) -> Result<(), TransitionError> {
        let mut ids = Vec::with_capacity(paused.len());
        for &binding in paused {
            if !self.contains(binding) {
                return Err(TransitionError::UnexpectedAttempt);
            }
            ids.push(binding.id);
        }
        ids.sort_unstable_by_key(|id| id.get());
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(TransitionError::UnexpectedAttempt);
        }
        self.paused = (!ids.is_empty()).then(|| ids.into());
        Ok(())
    }
}
