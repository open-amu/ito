//! A profile shutdown retains every exclusive drain through its final
//! watermark, even while another writer is still waiting to close.

use super::{
    Binding, CheckpointStore, Checkpoints, DriverResolver, FileRoot, History, Instant,
    ShutdownDriver, ShutdownProof, StoreFailure, WorkerError,
};
use crate::shutdown::closing::{Closing, Stamp};
use ito_domain::Task;
use ito_ports::{files::DrainLease, shutdown::StoppedWriter};

enum Custody<F: FileRoot> {
    Closing(Closing),
    Exclusive(Stamp, StoppedWriter, DrainLease<F>),
}

pub(super) struct Writer<'a, F: FileRoot> {
    pub(super) root: &'a F,
    custody: Custody<F>,
}

impl<'a, F: FileRoot> Writer<'a, F> {
    pub(super) fn new(binding: Binding, root: &'a F) -> Self {
        Self {
            root,
            custody: Custody::Closing(Closing::new(binding)),
        }
    }

    pub(super) fn binding(&self) -> Binding {
        match &self.custody {
            Custody::Closing(writer) => writer.binding(),
            Custody::Exclusive(_, stopped, _) => stopped.binding,
        }
    }

    pub(super) fn snapshot(
        &self,
        store: &impl CheckpointStore,
        history: History,
    ) -> Result<Task, WorkerError> {
        let Custody::Closing(writer) = &self.custody else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        writer.snapshot(store, history)
    }

    pub(super) fn pause<R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        drivers: &R,
        history: History,
    ) -> Result<bool, WorkerError> {
        match &mut self.custody {
            Custody::Closing(writer) => writer.pause(drivers, history),
            Custody::Exclusive(..) => Ok(true),
        }
    }

    pub(super) fn retire<S: CheckpointStore, R: DriverResolver<Driver: ShutdownDriver> + ?Sized>(
        &mut self,
        store: &S,
        history: History,
        drivers: &R,
        worker: &Checkpoints<'_, S, R>,
        deadline: Instant,
    ) -> Result<bool, WorkerError> {
        let Custody::Closing(writer) = &mut self.custody else {
            return Ok(true);
        };
        writer.flush(store, history, false, |binding| {
            worker.final_capture(binding)
        })?;
        if Instant::now() >= deadline {
            return Ok(false);
        }
        let (stamp, stopped) = writer.close(drivers, history)?;
        if Instant::now() >= deadline {
            return Ok(false);
        }
        let group = store.manifest(history, stopped.binding.attempt.execution.task)?;
        let lease = DrainLease::acquire(self.root, group)?;
        self.custody = Custody::Exclusive(stamp, stopped, lease);
        Ok(true)
    }

    pub(super) fn proof(&self) -> Result<ShutdownProof<'_>, StoreFailure> {
        let Custody::Exclusive(stamp, stopped, ref lease) = self.custody else {
            return Err(StoreFailure::InvalidPlan);
        };
        ShutdownProof::new(stopped, stamp.revision, stamp.serial, lease)
    }
}
