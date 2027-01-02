//! Serialize one binding's controls. Only a new, durably authorized action
//! may reach the driver. After removal a stop can interrupt a selection
//! whose original sender has relinquished its grant.

mod report;
mod selection;

#[cfg(test)]
mod tests;

use ito_domain::Binding;
use ito_engine::control::{Work, plan_control};
use ito_ports::{
    control::{
        Action, ActionKind, ControlDriver, ControlStore, Outcome, Progress, Report, StopPageRequest,
    },
    session::DriverResolver,
    store::{History, StoreFailure},
};

use crate::scheduler::Scheduler;
use crate::{WorkerError, routing::resolve};

/// Host control of verified binding lifetimes in one profile history.
/// The host owns the store and resolver. Dropping this borrowed worker
/// neither cancels committed work nor closes either resource.
pub struct Controls<'a, S, R: ?Sized> {
    store: &'a S,
    history: History,
    drivers: &'a R,
    scheduler: &'a Scheduler,
}

impl<'a, S, R> Controls<'a, S, R>
where
    S: ControlStore,
    R: DriverResolver<Driver: ControlDriver> + ?Sized,
{
    /// Bind every control and its subsequent replies to the original history.
    pub fn new(store: &'a S, history: History, drivers: &'a R, scheduler: &'a Scheduler) -> Self {
        Self {
            store,
            history,
            drivers,
            scheduler,
        }
    }

    /// Perform at most one driver call. If intent changes meanwhile, the
    /// caller schedules another step after this outcome has been resolved.
    /// Queue [`Progress::Paging`] immediately for the same binding. Back off
    /// on [`Progress::Stopping`] until the next lookup or a notification.
    /// On [`WorkerError::RetryInspection`] retain the original action key.
    /// On [`WorkerError::StopReportTooLarge`] only inspect the original
    /// action once the driver can provide a reply within the budget.
    /// A new selection requires [Self::drive_selection]. This entry point
    /// can inspect an existing selection, but returns [Progress::SelectionRequired]
    /// before sending one without payload pins.
    pub fn drive(&self, binding: Binding) -> Result<Progress, WorkerError> {
        let facts = self.store.control_snapshot(self.history, binding)?;
        let slots = facts.inspection_slots;
        let proposal = match plan_control(binding, facts)? {
            Work::Idle => return Ok(Progress::Idle),
            Work::Inspect { action, offset } => return self.inspect(action, offset, slots),
            Work::Dispatch(proposal) => match proposal.kind() {
                ActionKind::Select(_) => return Ok(Progress::SelectionRequired),
                ActionKind::Pause | ActionKind::Resume | ActionKind::Stop => proposal,
            },
        };
        let session = binding.attempt.execution.session;
        let mut permit = self
            .scheduler
            .control(session.instance, proposal.kind(), 0)?;
        let _binding_turn = permit.binding_turn(binding)?;
        let driver = resolve(self.drivers, session)?;
        let _admission = self.scheduler.begin_admission()?;
        let action = self.store.begin_control(self.history, proposal)?;
        self.finish(action, driver.control(action, self.page(0)), 0)
    }

    fn inspect(
        &self,
        action: Action,
        offset: usize,
        slots: usize,
    ) -> Result<Progress, WorkerError> {
        // An interrupted lookup is already eligible for another inspection.
        let _permit = self.scheduler.inspection(action, slots)?;
        let driver = resolve(self.drivers, action.binding.attempt.execution.session)?;
        let report = driver.inspect_control(action, self.page(offset));
        let reply = report::bounded(self.scheduler, Some(action), report, slots)?;
        Ok(self.store.finish_control(self.history, action, reply)?)
    }

    fn finish(
        &self,
        action: Action,
        report: Report,
        width: usize,
    ) -> Result<Progress, WorkerError> {
        let reply = match report::bounded(self.scheduler, Some(action), report, width) {
            Ok(reply) => reply,
            Err(error) => {
                // The call escaped. A failed fallback must return the retry
                // key even when the driver exceeded its reply budget.
                self.schedule_inspection(action)?;
                return Err(error);
            }
        };
        let result = self.store.finish_control(self.history, action, reply);
        if let Err(error) = result
            && needs_inspection_retry(error)
        {
            self.schedule_inspection(action)?;
        }
        Ok(result?)
    }

    /// Correlate a late control notification without granting a new delivery.
    /// Oversized notifications leave all pending work unchanged.
    pub fn observe(&self, report: Report) -> Result<Progress, WorkerError> {
        let selected = match &report.outcome {
            Outcome::Selected { enabled } => Some(enabled.len()),
            _ => None,
        };
        let _permit = self.scheduler.notification(selected)?;
        let report = report::bounded(self.scheduler, None, report, selected.unwrap_or(0))?;
        Ok(self.store.record_control(self.history, report)?)
    }

    /// Reschedule a failed result commit using its original key. This makes no
    /// driver call. A committed result takes precedence over the fallback.
    pub fn retry_inspection(&self, action: Action) -> Result<Progress, WorkerError> {
        let _permit = self.scheduler.urgent(size_of::<Report>())?;
        self.schedule_inspection(action)
    }

    fn schedule_inspection(&self, action: Action) -> Result<Progress, WorkerError> {
        if action.history != self.history {
            return Err(StoreFailure::WrongEpoch.into());
        }
        let unknown = Report {
            action,
            outcome: Outcome::Unknown,
        };
        self.store
            .finish_control(self.history, action, unknown)
            .map_err(|cause| {
                if needs_inspection_retry(cause) {
                    WorkerError::RetryInspection { action, cause }
                } else {
                    cause.into()
                }
            })
    }

    fn page(&self, offset: usize) -> StopPageRequest {
        StopPageRequest {
            offset,
            limit: self.scheduler.stop_child_limit(),
        }
    }
}

// A mismatched reply already scheduled inspection. A mismatched binding
// requires fresh facts. Otherwise keep the action key until the store
// confirms it can be inspected without sending another control.
fn needs_inspection_retry(cause: StoreFailure) -> bool {
    use StoreFailure as F;

    match cause {
        F::UnmatchedReply | F::UnmatchedBinding => false,
        F::Unauthorized
        | F::WrongEpoch
        | F::CursorExpired
        | F::RequestExpired
        | F::ClockRegression
        | F::RequestConflict
        | F::QuotaExceeded
        | F::StalePlan
        | F::InvalidPlan
        | F::UnmatchedEvidence
        | F::RecoveryRequired
        | F::PieceRecheckRequired { .. }
        | F::OutOfRange
        | F::Busy
        | F::Closed
        | F::Full
        | F::OutputFull
        | F::Corrupt
        | F::Unavailable
        | F::OutcomeUnknown => true,
    }
}
