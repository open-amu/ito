//! Retire one writer while retaining its claims and user intent.

use super::{SessionExit, SessionExitStore};
use crate::{
    files::{DrainLease, FileRoot},
    shutdown::StoppedWriter,
    store::{CommitPlan, History, StoreFailure},
};

/// Evidence for the outgoing execution. Both paths require an independent
/// exclusive drain of the exact claimed files during the transaction.
#[derive(Debug)]
pub enum RetirementProof {
    /// The original writer stopped after flushing any confirmed selection.
    Stopped(StoppedWriter),
    /// An independent survey covers the old writer or unanswered create.
    Exited(SessionExit),
}

/// Advance one task to a fresh execution without granting a writer.
pub trait RetirementStore: SessionExitStore {
    /// Recheck the revision, claims, session and proof in the same transaction.
    /// Keep all claims and require a new grant before any driver can write.
    fn retire<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        proof: RetirementProof,
        lease: &DrainLease<F>,
    ) -> Result<(), StoreFailure>;
}
