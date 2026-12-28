//! Retire one writer while retaining its claims and user intent.

use super::{SessionExit, SessionExitStore};
use crate::{
    files::{DrainLease, FileRoot, Manifest, Payload},
    shutdown::{ShutdownDriver, StoppedWriter},
    store::{CommitPlan, History, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{Binding, Selection, Task};

/// Keep the reason for discarding a flushed sample across retries. The
/// user may resume while the driver is closing or the lease is draining.
///
/// ```
/// use ito_ports::checkpoint::RetirementPause;
/// fn pending(task: &ito_domain::Task, binding: ito_domain::Binding) -> Option<RetirementPause> {
///     RetirementPause::new(task, binding)
/// }
/// ```
/// ```compile_fail
/// use ito_ports::checkpoint::RetirementPause;
/// fn forge(binding: ito_domain::Binding) -> RetirementPause { RetirementPause(binding) }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct RetirementPause(Binding);

impl RetirementPause {
    /// Record the obligation at the physical flush. The caller serializes
    /// the binding and checks for outstanding grants before and after it.
    pub fn new(task: &Task, binding: Binding) -> Option<Self> {
        task.awaiting_pause_at_retirement(binding)
            .then_some(Self(binding))
    }

    /// Require actual closure of that same writer. Poll Busy on this
    /// driver. A failed audit requires separate unsealed retirement.
    pub fn close(
        self,
        driver: &(impl ShutdownDriver + ?Sized),
        history: History,
    ) -> Result<UnsealedWriter, StoreFailure> {
        let binding = self.0;
        if driver.session() != binding.attempt.execution.session
            || driver.close_writer(history, binding)? != (StoppedWriter { history, binding })
        {
            return Err(StoreFailure::UnmatchedBinding);
        }
        Ok(UnsealedWriter { history, binding })
    }
}

/// A joined writer without a usable final sample. A pause was unobserved
/// at the flush or the driver independently confirmed a failed file audit.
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
    /// The picker closed without a seal. No checkpoint may be inferred.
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
