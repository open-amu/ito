//! A definite refusal consumes its grant. A late answer cannot match the
//! next issue even if the filesystem has not changed.

use super::CommitPlan;
use crate::{
    deletion::{DeletionPhase, DeletionRecord},
    store::{History, StoreFailure},
};

impl CommitPlan<DeletionRecord, ()> {
    /// Propose one observation or one grant. Only a fully checked and
    /// committed change can authorize its corresponding file operation.
    pub fn cleanup(current: &DeletionRecord, phase: DeletionPhase) -> Result<Self, StoreFailure> {
        use DeletionPhase::*;
        let allowed = match current.phase {
            Pending => matches!(phase, Isolating | Skipped),
            Isolating => matches!(phase, Pending | Isolated | Skipped),
            Isolated => matches!(phase, Erasing | Skipped),
            Erasing => matches!(phase, Removed | Skipped | Unknown | Isolated),
            Removed | Skipped | Unknown => false,
        };
        if !allowed || current.revision == 0 {
            return Err(StoreFailure::InvalidPlan);
        }
        let revision = current
            .revision
            .checked_add(1)
            .ok_or(StoreFailure::OutOfRange)?;
        let next = DeletionRecord {
            revision,
            phase,
            ..current.clone()
        };
        Ok(Self::update(current, next, ()))
    }

    /// Recheck against the active history and current row under drain.
    pub fn matches(&self, history: History, current: &DeletionRecord) -> bool {
        history == current.history && self.expected() == Some(current)
    }
}
