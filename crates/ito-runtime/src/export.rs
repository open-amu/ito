//! Keep a single workspace from target admission through the final
//! observation. Never repeat publication when recording its outcome fails.

use crate::scheduler::{ExportSlot, Scheduler};
use ito_domain::{FileId, TaskId};
use ito_engine::export::{ExportDecision, reconcile_export};
use ito_ports::{
    acceptance::Scope,
    export::{
        ExportDestination, ExportLocation, ExportPhase, ExportPlan, ExportRecord, ExportStatus,
        ExportStore,
    },
    playback::PlaybackGrant,
    store::StoreFailure,
};

/// One admitted copy for this profile. Hold it until the driver releases
/// its pins. Drop cancels further work and returns the ordinary permit.
/// A fresh call with identical arguments resolves a missing reply.
///
/// ```
/// use ito_runtime::Export;
/// fn cancel<S>(entry: Export<'_,S>) { drop(entry); }
/// ```
/// ```compile_fail
/// use ito_runtime::Export;
/// fn reuse<S>(entry: Export<'_,S>) { drop(entry._slot); }
/// ```
pub struct Export<'a, S> {
    store: &'a S,
    scope: Scope,
    task: TaskId,
    file: FileId,
    _slot: ExportSlot,
}

impl<'a, S: ExportStore> Export<'a, S> {
    /// Acquire before opening the target. A refusal has no external effect.
    pub fn new(
        store: &'a S,
        scope: Scope,
        task: TaskId,
        file: FileId,
        scheduler: &Scheduler,
    ) -> Result<Self, StoreFailure> {
        Ok(Self {
            store,
            scope,
            task,
            file,
            _slot: scheduler.export_slot()?,
        })
    }

    /// Verify or publish one payload. Only a successful issue commit grants
    /// a call. Inspecting an older result never requires a new source read.
    pub fn run<D: ExportDestination>(&mut self, target: &D) -> Result<ExportStatus, D::Error> {
        let existing = target.store(|| {
            self.store
                .export_record(self.scope, self.task, target.destination())
        })?;
        match existing {
            None => self.prepare(target),
            Some(record) => self.recover(target, &record),
        }
    }

    fn prepare<D: ExportDestination>(&self, target: &D) -> Result<ExportStatus, D::Error> {
        let grant = target.acquire(self.task, self.file)?;
        let source = target.store(|| self.store.export_source(self.scope, grant))?;
        if source.task != self.task || source.file != self.file {
            return Err(StoreFailure::StalePlan.into());
        }
        let proof = target.stage(grant)?;
        if target.inspect(&proof)? != ExportLocation::Prepared {
            return Ok(ExportStatus::Conflict);
        }
        let record = ExportRecord {
            history: self.scope.history(),
            source,
            destination: target.destination(),
            parent: target.parent(),
            proof,
            phase: ExportPhase::Prepared,
        };
        let plan = ExportPlan::prepare_export(record.clone(), grant)?;
        self.commit(target, &plan)?;
        self.issue(target, &record, grant)
    }

    fn recover<D: ExportDestination>(
        &self,
        target: &D,
        record: &ExportRecord,
    ) -> Result<ExportStatus, D::Error> {
        if record.source.task != self.task
            || record.source.file != self.file
            || record.destination != target.destination()
        {
            return Err(StoreFailure::RequestConflict.into());
        }
        if record.history != self.scope.history() {
            return Err(StoreFailure::WrongEpoch.into());
        }
        if record.parent != target.parent() {
            return Ok(ExportStatus::Conflict);
        }
        let location = target.inspect(&record.proof)?;
        // Inspection can race revocation. Even a historical result needs a
        // fresh read under the original scope before delivery.
        let observed = target.store(|| {
            self.store
                .export_record(self.scope, self.task, record.destination)
        })?;
        if observed.as_ref() != Some(record) {
            return Err(StoreFailure::StalePlan.into());
        }
        match reconcile_export(record.phase, location) {
            ExportDecision::Issue => {
                let grant = target.acquire(self.task, self.file)?;
                if target.store(|| self.store.export_source(self.scope, grant))? != record.source {
                    return Err(StoreFailure::StalePlan.into());
                }
                target.recheck(grant)?;
                self.issue(target, record, grant)
            }
            ExportDecision::Confirm => self.confirm(target, record),
            ExportDecision::Readable => Ok(ExportStatus::Published),
            ExportDecision::Conflict => Ok(ExportStatus::Conflict),
        }
    }

    fn issue<D: ExportDestination>(
        &self,
        target: &D,
        record: &ExportRecord,
        grant: PlaybackGrant,
    ) -> Result<ExportStatus, D::Error> {
        let plan = ExportPlan::publish_export(record, grant)?;
        self.commit(target, &plan)?;
        // The right is spent even if a late refusal arrives. Recheck the
        // exact reader and original grant immediately before the effect.
        let live = target.store(|| self.store.export_source(self.scope, grant));
        if live.as_ref().ok() != Some(&record.source) {
            return Err(StoreFailure::OutcomeUnknown.into());
        }
        match target.publish(&record.proof, grant) {
            Ok(()) => {}
            Err(StoreFailure::Unavailable) => return Err(StoreFailure::Unavailable.into()),
            Err(StoreFailure::RequestConflict) => {
                let current = target.store(|| {
                    self.store
                        .export_record(self.scope, self.task, record.destination)
                });
                if current.as_ref().ok().and_then(Option::as_ref) == Some(plan.next()) {
                    return Ok(ExportStatus::Conflict);
                }
                return Err(StoreFailure::OutcomeUnknown.into());
            }
            Err(_) => return Err(StoreFailure::OutcomeUnknown.into()),
        }
        // Once the name may have changed, even cancellation or a closed
        // database requires inspection. Never turn that result into Busy.
        let result = target.inspect(&record.proof).and_then(|location| {
            if location != ExportLocation::Published {
                return Ok(ExportStatus::Conflict);
            }
            self.confirm(target, plan.next())
        });
        result.map_err(|_| StoreFailure::OutcomeUnknown.into())
    }

    fn confirm<D: ExportDestination>(
        &self,
        target: &D,
        record: &ExportRecord,
    ) -> Result<ExportStatus, D::Error> {
        self.commit(target, &ExportPlan::confirm_export(record)?)?;
        Ok(ExportStatus::Published)
    }

    fn commit<D: ExportDestination>(&self, target: &D, plan: &ExportPlan) -> Result<(), D::Error> {
        target.store(|| self.store.commit_export(self.scope, plan.clone()))
    }
}
