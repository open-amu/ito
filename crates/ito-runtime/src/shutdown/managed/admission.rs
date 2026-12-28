//! Validate every supplied session and registered root before signalling
//! any writer. An incomplete set must not retire unrelated live groups.

use super::{
    Binding, CheckpointStore, DriverResolver, FileRoot, History, ManagedShutdown, MonotonicClock,
    Phase, Scheduler, ShutdownDriver, ShutdownStore, StoreFailure, WorkerError, Writer,
};

impl<
    'a,
    S: CheckpointStore + ShutdownStore,
    R: DriverResolver<Driver: ShutdownDriver> + ?Sized,
    F: FileRoot,
> ManagedShutdown<'a, S, R, F>
{
    /// Bind all writers in one root to the open history.
    pub fn new(
        store: &'a S,
        history: History,
        scheduler: &'a Scheduler,
        drivers: &'a R,
        clock: &'a dyn MonotonicClock,
        root: &'a F,
        bindings: &[Binding],
    ) -> Result<Self, WorkerError> {
        Self::with_roots(
            store,
            history,
            scheduler,
            drivers,
            clock,
            bindings.iter().map(|b| (*b, root)),
        )
    }

    /// A profile may have multiple roots. Each entry names the registered
    /// root for this exact writer. The first close verifies the entire set.
    pub fn with_roots(
        store: &'a S,
        history: History,
        scheduler: &'a Scheduler,
        drivers: &'a R,
        clock: &'a dyn MonotonicClock,
        groups: impl IntoIterator<Item = (Binding, &'a F)>,
    ) -> Result<Self, WorkerError> {
        let mut writers: Vec<Writer<'a, F>> = Vec::new();
        for (binding, root) in groups {
            scheduler.check_writers(
                writers
                    .len()
                    .checked_add(1)
                    .ok_or(StoreFailure::OutOfRange)?,
            )?;
            if root.profile() != history.profile {
                return Err(StoreFailure::Unauthorized.into());
            }
            if writers.iter().any(|w| w.binding().id == binding.id) {
                return Err(StoreFailure::UnmatchedBinding.into());
            }
            writers.push(Writer::new(binding, root));
        }
        Ok(Self {
            store,
            history,
            scheduler,
            drivers,
            clock,
            writers,
            phase: Phase::Open,
        })
    }

    pub(super) fn preflight(&self) -> Result<(), WorkerError> {
        self.store.check_history(self.history)?;
        for writer in &self.writers {
            writer.snapshot(self.store, self.history)?;
            super::resolve(self.drivers, writer.binding().attempt.execution.session)?;
        }
        self.check_groups()
    }

    pub(super) fn check_groups(&self) -> Result<(), WorkerError> {
        let groups = self
            .writers
            .iter()
            .map(|w| w.root.identity().map(|root| (w.binding(), root)))
            .collect::<Result<Vec<_>, _>>()?;
        self.store.check_writers(self.history, &groups)?;
        Ok(())
    }
}
