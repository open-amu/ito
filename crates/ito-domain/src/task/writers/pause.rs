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

    pub(in crate::task) fn rebuild_pauses(
        &mut self,
        verified_cycles: u64,
        pause_changes: u64,
        paused: &[Binding],
    ) -> Result<(), TransitionError> {
        if pause_changes > 0 && self.is_empty() {
            return Err(TransitionError::NotReady);
        }
        // Before the first complete survey every writer starts running.
        // Each observation flips one bit. Each pause no longer present must
        // therefore pair with a resume. A survey can replace the entire set.
        if verified_cycles == 0 {
            let count = u64::try_from(paused.len()).map_err(|_| TransitionError::NotReady)?;
            let paired = pause_changes
                .checked_sub(count)
                .ok_or(TransitionError::NotReady)?;
            if !paired.is_multiple_of(2) {
                return Err(TransitionError::NotReady);
            }
        }
        self.replace_paused(paused)
    }

    // Reconstruction validates identities even if the snapshot is inherited
    // and its observations cannot yet be trusted.
    pub(super) fn replace_paused(&mut self, paused: &[Binding]) -> Result<(), TransitionError> {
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
