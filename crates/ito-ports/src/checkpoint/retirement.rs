//! Retire one writer while retaining its claims and user intent.

use super::{SessionExit, SessionExitStore};
use crate::{
    files::{DrainLease, FileRoot, Manifest, Payload},
    shutdown::{ShutdownDriver, StoppedWriter},
    store::{CommitPlan, History, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{Binding, Selection, Task};

/// A joined writer whose payload audit could not authorize a checkpoint.
/// This can only transfer claims. It cannot supply a shutdown watermark.
///
/// ```
/// use ito_ports::checkpoint::UnsealedWriter;
/// fn owner(proof: UnsealedWriter) -> ito_domain::Binding { proof.binding() }
/// ```
/// ```compile_fail
/// use ito_ports::checkpoint::UnsealedWriter;
/// fn replace(proof: &mut UnsealedWriter, next: ito_domain::Binding) { proof.binding = next; }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct UnsealedWriter {
    history: History,
    binding: Binding,
}

impl UnsealedWriter {
    /// Ask the original driver to finish the original writer without a
    /// checkpoint. On Busy poll the same binding. Keep custody on failure.
    pub fn verify(
        driver: &(impl ShutdownDriver + ?Sized),
        history: History,
        binding: Binding,
    ) -> Result<Self, StoreFailure> {
        if driver.session() != binding.attempt.execution.session
            || driver.retire_unsealed(history, binding)? != binding
        {
            return Err(StoreFailure::UnmatchedBinding);
        }
        Ok(Self { history, binding })
    }

    /// History checked by the driver.
    pub fn history(self) -> History {
        self.history
    }

    /// Lifetime closed by the driver.
    pub fn binding(self) -> Binding {
        self.binding
    }
}

/// Evidence for the outgoing execution. All paths require an independent
/// exclusive drain of the exact claimed files during the transaction.
#[derive(Debug)]
pub enum RetirementProof {
    /// The original writer stopped after flushing any confirmed selection.
    Stopped(StoppedWriter),
    /// Payload identity failed the final audit. No checkpoint may be inferred.
    Unsealed(UnsealedWriter),
    /// An independent survey covers the old writer or unanswered create.
    Exited(SessionExit),
}

/// Advance one task to a fresh execution without granting a writer.
pub trait RetirementStore: SessionExitStore {
    /// Load only the installed selection behind an unsent replacement.
    /// Verify the live writer and absence of outstanding controls. This
    /// permits a final flush, never a new checkpoint or another send.
    fn retirement_group(
        &self,
        history: History,
        task: &Task,
        binding: Binding,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>;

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
