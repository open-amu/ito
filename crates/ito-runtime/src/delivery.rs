//! One delivery step at a time. A driver call is never inside a transaction.
//! A failed or ambiguous commit cannot grant permission to call the driver.

mod evidence;

use ito_domain::{CreateAttempt, Download, TaskId};
use ito_engine::{PlanError, plan_dispatch};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, DeliverySnapshot, DeliveryStore},
    files::{FileRoot, FileStore, ManagedDriver, WriteLease},
    session::DriverResolver,
    store::{CommitPlan, History, StoreFailure},
};

use crate::{WorkerError, routing::resolve};
use crate::{
    files::group_bytes,
    scheduler::{Permit, Scheduler},
};

/// Worker bound to one profile history. Only the host can construct it.
/// It has no client grants and cannot submit new user commands.
/// The host owns the store and resolver. Dropping this borrowed worker
/// neither cancels committed work nor closes either resource.
pub struct Delivery<'a, S, R: ?Sized> {
    store: &'a S,
    history: History,
    drivers: &'a R,
    scheduler: &'a Scheduler,
}

impl<'a, S, R> Delivery<'a, S, R>
where
    S: DeliveryStore,
    R: DriverResolver<Driver: CreateDriver> + ?Sized,
{
    /// Bind delayed work to its original storage history and session registry.
    pub fn new(store: &'a S, history: History, drivers: &'a R, scheduler: &'a Scheduler) -> Self {
        Self {
            store,
            history,
            drivers,
            scheduler,
        }
    }

    /// Commit permission before issuing exactly one create. Never retry a call.
    /// A missing original adapter blocks dispatch without replacing its
    /// session, consuming a delivery number or discarding the output claim.
    pub fn dispatch(&self, task: TaskId) -> Result<CreateAttempt, WorkerError> {
        self.issue(task, |driver, attempt, download, plan, _| {
            self.store.persist(self.history, plan, None)?;
            Ok(driver.create(attempt, download))
        })
    }

    /// Supply the registered root for this task. A registration mismatch
    /// returns Unauthorized before opening files or consuming an attempt.
    /// Register the saved content before retrying. Pin every artifact before
    /// committing permission, then transfer the live group to the driver.
    pub fn dispatch_files<F: FileRoot>(
        &self,
        task: TaskId,
        root: &F,
    ) -> Result<CreateAttempt, WorkerError>
    where
        S: FileStore,
        R::Driver: ManagedDriver<F::WriteHandle>,
    {
        self.issue(task, |driver, attempt, download, plan, permit| {
            let content_id = driver.content_id();
            self.store
                .metainfo_status(self.history, task)?
                .check_registration(content_id)?;
            let header = self.store.manifest_header(self.history, task)?;
            let bytes = group_bytes(header.target_count)?;
            permit.charge(bytes.checked_mul(2).ok_or(StoreFailure::OutOfRange)?)?;
            let manifest = self.store.manifest(self.history, task)?;
            let lease = WriteLease::acquire(root, manifest)?;
            self.store
                .dispatch_files(self.history, plan, &lease, content_id)?;
            let (manifest, handle) = lease.into_handle();
            Ok(driver.create_files(attempt, download, &manifest, handle))
        })
    }

    fn issue(
        &self,
        task: TaskId,
        call: impl FnOnce(
            &R::Driver,
            CreateAttempt,
            Download,
            CommitPlan,
            &mut Permit,
        ) -> Result<CreateEvidence, WorkerError>,
    ) -> Result<CreateAttempt, WorkerError> {
        let facts = snapshot(self.store, self.history, task)?;
        if facts.recovery_required {
            return Err(WorkerError::RecoveryRequired);
        }
        let execution = facts.task.execution();
        let mut permit = self.scheduler.dispatch(execution.session.instance)?;
        let _admission = self.scheduler.begin_admission()?;
        let driver = resolve(self.drivers, execution.session)?;
        let attempt = CreateAttempt {
            execution,
            number: facts.next.ok_or(StoreFailure::OutOfRange)?,
        };
        let plan = plan_dispatch(&facts.task, attempt, facts.claim, facts.displaced)?;
        let evidence = call(driver, attempt, facts.task.download(), plan, &mut permit)?;
        self.finish(attempt, evidence)
    }

    // A replacement create uses the same uncertainty and quarantine rules.
    pub(crate) fn finish(
        &self,
        attempt: CreateAttempt,
        evidence: CreateEvidence,
    ) -> Result<CreateAttempt, WorkerError> {
        if evidence.attempt() != attempt || evidence::requires_inventory_ticket(evidence) {
            // Preserve the foreign reply even if scheduling the original
            // lookup fails. Attempt both writes if either store call fails.
            let isolated = self.store.isolate(self.history, evidence);
            self.record(CreateEvidence::OutcomeUnknown(attempt), None)?;
            isolated?;
            return Err(WorkerError::UnmatchedEvidence);
        }
        if let Err(error) = self.record(evidence, None) {
            // A failed result commit may leave an authorized call in flight.
            // If the store is usable, schedule read-only investigation now.
            // A committed result is idempotent. Otherwise startup recovers it.
            let _ = self.record(CreateEvidence::OutcomeUnknown(attempt), None);
            return Err(error);
        }
        Ok(attempt)
    }

    /// Read-only work due now. A cooling or already claimed lookup is skipped.
    pub fn pending(&self, task: TaskId) -> Result<Vec<CreateAttempt>, WorkerError> {
        let mut permit = self.scheduler.urgent(size_of::<TaskId>())?;
        let keys = self.store.pending(self.history, task)?;
        permit.include(&keys)?;
        Ok(keys)
    }

    /// Recheck early after a reconnect or a signal that the call has settled.
    /// This does not grant permission to create a new writer.
    pub fn resume_inventory(&self, attempt: CreateAttempt) -> Result<(), WorkerError> {
        let _permit = self.scheduler.urgent(size_of::<CreateAttempt>())?;
        Ok(self.store.resume(self.history, attempt)?)
    }
}

pub(crate) fn snapshot(
    store: &impl DeliveryStore,
    history: History,
    task: TaskId,
) -> Result<DeliverySnapshot, WorkerError> {
    store
        .delivery_snapshot(history, task)?
        .ok_or(PlanError::TaskNotFound.into())
}
