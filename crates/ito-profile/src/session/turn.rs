//! A conflicting edit requires a new plan on the same live writer. Keep
//! any obligation to schedule inspection until the store acknowledges it.

use super::*;
use ito_ports::network::NetworkDriver;

#[cfg(test)]
mod tests;

impl SessionWorker<'_> {
    // Use the binding only as a lookup key. A live control snapshot already
    // includes current intent, ownership and any earlier delivery in flight.
    pub(super) fn snapshot(
        &self,
        previous: Option<Binding>,
    ) -> Result<(Task, Option<Binding>, bool), ProfileError> {
        let store = &*self.shared.store;
        let binding = match previous {
            Some(binding) => binding,
            None => {
                let task = self.shared.task(self.task_id)?;
                let Some(binding) = task.writers().bindings().next() else {
                    return Ok((task, None, false));
                };
                binding
            }
        };
        let facts = store.control_snapshot(store.history(), binding)?;
        Ok((
            facts.task,
            (!facts.retired).then_some(binding),
            facts.pending.is_some(),
        ))
    }

    pub(super) fn recovery_errors(
        &mut self,
        errors: Vec<WorkerError>,
    ) -> Result<DriveOutcome, ProfileError> {
        let mut failure = None;
        for error in errors {
            if let WorkerError::RetryInspection { action, .. } = error {
                self.inspection = Some(action);
            }
            let cause = ProfileError::from(error);
            if Shared::terminal(&cause) {
                return Err(cause);
            }
            failure.get_or_insert(cause);
        }
        Err(failure.unwrap_or(ProfileError::Thread))
    }

    pub(super) fn hold_files(&mut self, binding: Option<Binding>) {
        self.hold.set(Local::Files);
        self.sharing = None;
        if let Some(binding) = binding {
            self.driver.inhibit_network(binding);
        }
        self.network.invalidate();
    }

    // A busy store or driver queue alone says nothing about the files.
    // The registered root can be displaced, or opening its owner marker
    // can need a free descriptor. Neither case settles a control.
    pub(super) fn waiting_for_root(&self) -> bool {
        matches!(
            self.root.identity(),
            Err(StoreFailure::Unavailable | StoreFailure::Busy | StoreFailure::Unauthorized)
        )
    }

    pub(super) fn turn(
        &mut self,
        action: DriveAction,
        task: &Task,
        binding: Option<Binding>,
        pending: bool,
    ) -> Result<DriveOutcome, ProfileError> {
        // A native pause can submit a flush under the original lease. Wait
        // for the root before a new control, never before inspection.
        if action == DriveAction::Control
            && !pending
            && self.inspection.is_none()
            && self.waiting_for_root()
        {
            self.hold_files(binding);
            return Ok(DriveOutcome::Retry);
        }
        let error = match self.act(action, task, binding) {
            Ok(result) => return Ok(result),
            Err(ProfileError::Worker(WorkerError::RetryInspection { action, cause })) => {
                self.inspection = Some(action);
                ProfileError::Storage(cause)
            }
            Err(error) => error,
        };
        match error {
            ProfileError::Storage(
                StoreFailure::Busy | StoreFailure::StalePlan | StoreFailure::OutcomeUnknown,
            ) => {}
            ProfileError::Driver(DriverError::Pending) => {
                if action == DriveAction::Observe && self.waiting_for_root() {
                    self.hold_files(binding);
                }
            }
            // Before the dispatch grant there is no writer to retire.
            // A fresh snapshot decides whether dispatch is still allowed.
            ProfileError::Storage(StoreFailure::Unavailable | StoreFailure::Unauthorized)
                if action == DriveAction::Dispatch =>
            {
                // Restoring a backup can expose a missing checkpoint or a
                // foreign replacement under the old name. A storage failure
                // after the actual grant belongs to creation recovery.
                #[cfg(test)]
                {
                    let gate = self
                        .shared
                        .refused_dispatch
                        .lock()
                        .expect("dispatch")
                        .take();
                    if let Some(gate) = gate {
                        gate();
                    }
                }
                let latest = reread(self.shared, || self.shared.task(self.task_id))?;
                if latest.execution() != task.execution()
                    || latest.last_attempt() != task.last_attempt()
                    || binding.is_some()
                    || !latest.writers().is_empty()
                {
                    return Err(error);
                }
                match latest.creation() {
                    // A removal can win during the failed open. Replan the
                    // new intent even when this worker now owns shutdown.
                    Creation::Ready | Creation::Superseded
                        if latest.control_version() != task.control_version() =>
                    {
                        return Ok(DriveOutcome::Done);
                    }
                    Creation::Ready => self.hold_files(None),
                    _ => return Err(error),
                }
            }
            // A stopped binding or superseded create only needs the
            // exclusive drain. During close no coordinator can retry it.
            ProfileError::Storage(StoreFailure::Unavailable)
                if action == DriveAction::Recover
                    && binding.is_none()
                    && task.desired() == Desired::Removed
                    && matches!(task.creation(), Creation::Bound(..) | Creation::Superseded) =>
            {
                return Ok(DriveOutcome::Retry);
            }
            ProfileError::Storage(StoreFailure::Unauthorized) if action == DriveAction::Select => {
                // A refused pin advances the projection before any send. Keep
                // this writer for the next choice or the original stop. Other
                // authorization failures must never stand in for a refusal.
                let latest = reread(self.shared, || self.shared.task(self.task_id))?;
                if latest.revision() == task.revision() || latest.execution() != task.execution() {
                    return Err(error);
                }
                if task.latest_selection() == latest.latest_selection()
                    && latest.selection() != task.selection()
                    && latest.confirmed_selection() == task.confirmed_selection()
                {
                    self.hold.set(Local::Files);
                }
                return Ok(DriveOutcome::Done);
            }
            ProfileError::Storage(StoreFailure::Unauthorized | StoreFailure::Unavailable)
                if action == DriveAction::Observe =>
            {
                self.hold_files(binding);
                let writer = binding.ok_or(StoreFailure::UnmatchedBinding)?;
                // A failed path audit alone does not stop the disk worker.
                // Let only the original owner attest the failed ticket.
                match self.driver.interrupted_transfer(writer) {
                    Ok(true) => self.transfer = Transfer::Interrupted,
                    Ok(false) => {}
                    Err(DriverError::Storage(
                        StoreFailure::Unauthorized | StoreFailure::Unavailable | StoreFailure::Busy,
                    )) => self.transfer = Transfer::WaitingForFiles,
                    Err(cause) => return Err(cause.into()),
                }
            }
            // A temporary root outage can fail the audit before lookup of
            // any child. Retain the original writer until a fresh audit or
            // a proven retirement. Only the rejection above settles a choice.
            ProfileError::Storage(StoreFailure::Unauthorized | StoreFailure::Unavailable)
                if matches!(
                    action,
                    DriveAction::Select
                        | DriveAction::Checkpoint
                        | DriveAction::Recheck
                        | DriveAction::Sharing
                ) =>
            {
                self.hold_files(binding);
            }
            ProfileError::Storage(cause @ (StoreFailure::Full | StoreFailure::OutputFull)) => {
                self.hold = Hold::Space(task.control_version(), self.hold.local());
                if let Some(binding) = binding {
                    self.driver.inhibit_network(binding);
                    self.sharing = None;
                    if cause == StoreFailure::OutputFull {
                        self.transfer = self
                            .transfer
                            .after_output_full(self.driver.interrupted_transfer(binding))?;
                    }
                }
                self.network.invalidate();
            }
            ProfileError::Worker(WorkerError::PayloadPinUnavailable { .. }) => {
                self.hold.set(Local::Files);
            }
            ProfileError::Worker(WorkerError::MetainfoUnconfirmed(_)) => {
                self.hold.set(Local::Metainfo);
                return Ok(DriveOutcome::Done);
            }
            // A pause or removal can win between scheduling Select and
            // the control snapshot. An unchanged invalid plan is fatal.
            ProfileError::Storage(StoreFailure::InvalidPlan)
                if action == DriveAction::Select
                    && reread(self.shared, || self.shared.task(self.task_id))?.revision()
                        != task.revision() => {}
            // A counter can advance within the last seal's clock tick.
            ProfileError::Worker(WorkerError::Planning(ito_engine::PlanError::Domain(
                ito_domain::DomainError::StaleSample,
            ))) if action == DriveAction::Sharing => {}
            ProfileError::Worker(WorkerError::Planning(_))
                if reread(self.shared, || self.shared.task(self.task_id))?.revision()
                    != task.revision() => {}
            error => return Err(error),
        }
        Ok(DriveOutcome::Retry)
    }
}
