//! Each voluntary check reserves one group before entering the same
//! exclusive drain as retirement. Never reuse a candidate after a lost claim.

use super::{CommitPlan, DrainLease, FileRoot, Files, StoreFailure, selection_bytes};
use ito_domain::Task;
use ito_ports::{
    acceptance::Scope,
    files::{FileStore, ReplaceMissing, ReplacementStore},
};

use crate::scheduler::Permit;
use ito_ports::files::ReplacementLease;

/// One candidate group under exclusive custody. Keep it during a short
/// refusal. Drop on cancellation, changed intent or loss of authority.
///
/// ```
/// use ito_runtime::Replacement;
/// use ito_ports::files::{FileRoot,ReplaceMissing};
/// fn pending<F:FileRoot>(item:&Replacement<F>) where F::Drain:ReplaceMissing{
///     let _=item.task();
/// }
/// ```
/// ```compile_fail
/// use ito_runtime::Replacement;
/// use ito_ports::files::{FileRoot,ReplaceMissing};
/// fn forge<F:FileRoot>(item:&mut Replacement<F>) where F::Drain:ReplaceMissing{
///     item.scope.authorization = todo!();
/// }
/// ```
#[must_use]
pub struct Replacement<F: FileRoot>
where
    F::Drain: ReplaceMissing,
{
    scope: Scope,
    task: Task,
    lease: ReplacementLease<F>,
    permit: Permit,
}

impl<F: FileRoot> Replacement<F>
where
    F::Drain: ReplaceMissing,
{
    /// Original unsent execution, claim and user intent for this inspection.
    pub fn task(&self) -> &Task {
        &self.task
    }
}

impl<S: FileStore + ReplacementStore, F: FileRoot> Files<'_, S, F>
where
    F::Drain: ReplaceMissing,
{
    /// Reserve ordinary memory for the complete group. Return None
    /// when every selected file was found. The short file drain slot
    /// is only for acquisition. Its return lets retirement proceed.
    pub fn prepare_replacement(
        &self,
        scope: Scope,
        task: &Task,
    ) -> Result<Option<Replacement<F>>, StoreFailure> {
        if scope.history() != self.history || self.root.profile() != scope.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let permit = self.scheduler.ordinary(selection_bytes()?)?;
        let slot = permit.file_drain()?;
        let _admission = self.scheduler.begin_admission()?;
        let base = self.store.manifest(self.history, task.execution().task)?;
        let drain = DrainLease::acquire(self.root, base)?;
        let (actual, selected, reserved) = self.store.replacement_files(scope, task)?;
        if **drain.verified().1 != actual {
            return Err(StoreFailure::StalePlan);
        }
        drop(actual);
        let lease = drain.replace_missing(selected, &reserved)?;
        let (_, _, before, after) = lease.verified();

        if before == after {
            return Ok(None);
        }
        drop(slot);
        Ok(Some(Replacement {
            scope,
            task: task.clone(),
            lease,
            permit,
        }))
    }

    /// Recheck the original pins, claim, execution and authorization.
    /// Retry Busy under the same scheduler, retaining the original lease.
    pub fn replace_missing(&self, candidate: &Replacement<F>) -> Result<(), StoreFailure> {
        if !candidate.permit.belongs_to(self.scheduler)
            || candidate.scope.history() != self.history
            || candidate.lease.verified().1.root != self.root.identity()?
        {
            return Err(StoreFailure::Unauthorized);
        }
        let _admission = self.scheduler.begin_admission()?;
        let plan =
            CommitPlan::replace_missing(candidate.task()).map_err(|_| StoreFailure::StalePlan)?;
        self.store
            .replace_missing(candidate.scope, plan, &candidate.lease)
    }
}
