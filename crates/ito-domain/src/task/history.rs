//! An older delivery can prove dangerous after its successor was authorized.
//! Keep the successor's state intact so its eventual outcome is still usable.

use alloc::sync::Arc;

use super::{Creation, Task, TransitionError};
use crate::{Binding, BindingId};

pub(super) type HistoricalWriters = Option<Arc<[Binding]>>;

impl Task {
    /// A frozen task cannot dispatch another create, open reads or transfer
    /// its output. A clear result alone does not establish file safety.
    pub fn is_frozen(&self) -> bool {
        self.frozen_after_restore
            || matches!(self.creation, Creation::Quarantined { .. })
            || !self.historical_writers().is_empty()
    }

    /// Verified writers from earlier attempts that had been ruled out.
    /// Their presence freezes new dispatch even if the latest action is ready.
    pub fn historical_writers(&self) -> &[Binding] {
        self.historical_writers.as_deref().unwrap_or_default()
    }

    /// Propose freezing the output after discovering an older writer. Storage
    /// must verify the actual retired delivery and its original absence proof.
    pub fn historical_writer(&self, binding: Binding) -> Result<Option<Self>, TransitionError> {
        self.check_execution(binding.attempt.execution)?;
        let last = self
            .last_attempt()
            .ok_or(TransitionError::UnexpectedAttempt)?;
        if binding.attempt.number.get() >= last.get()
            || matches!(self.creation, Creation::Bound(_, id) if id == binding.id)
            || self.quarantined_writers().contains(&binding.id)
        {
            return Err(TransitionError::UnexpectedAttempt);
        }
        let known = self.historical_writers();
        let index = match known.binary_search_by_key(&binding.id.get(), |b| b.id.get()) {
            Ok(i) if known[i] == binding => return Ok(None),
            Ok(_) => return Err(TransitionError::UnexpectedAttempt),
            Err(i) => i,
        };
        let mut next = self.next_revision()?;
        let mut writers = known.to_vec();
        writers.insert(index, binding);
        next.historical_writers = Some(writers.into());
        Ok(Some(next))
    }

    pub(super) fn check_binding_lifetime(&self, id: BindingId) -> Result<(), TransitionError> {
        if self
            .historical_writers()
            .iter()
            .any(|binding| binding.id == id)
        {
            return Err(TransitionError::UnexpectedAttempt);
        }
        Ok(())
    }
}
