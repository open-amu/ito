//! Serialize one binding's controls. Only a new, durably authorized action
//! may reach the driver. An unresolved delivery permits inspection alone.

use std::sync::Arc;

use ito_domain::Binding;
use ito_engine::control::{Work, plan_control};
use ito_ports::{
    control::{Action, ControlDriver, ControlStore, Outcome, Progress, Report},
    session::DriverResolver,
    store::{History, StoreFailure},
};

use crate::{WorkerError, routing::resolve};

/// Host control of verified binding lifetimes in one profile history.
pub struct Controls<S> {
    store: Arc<S>,
    history: History,
}

impl<S: ControlStore> Controls<S> {
    /// Bind every control and its subsequent replies to the original history.
    pub fn new(store: Arc<S>, history: History) -> Self {
        Self { store, history }
    }

    /// Perform at most one driver call. If intent changes meanwhile, the
    /// caller schedules another step after this outcome has been resolved.
    /// On [`WorkerError::RetryInspection`] retain the original action key.
    pub fn drive(
        &self,
        binding: Binding,
        drivers: &(impl DriverResolver<Driver: ControlDriver> + ?Sized),
    ) -> Result<Progress, WorkerError> {
        let driver = resolve(drivers, binding.attempt.execution.session)?;
        let facts = self.store.control_snapshot(self.history, binding)?;
        let action = match plan_control(binding, facts)? {
            Work::Idle => return Ok(Progress::Idle),
            Work::Inspect(action) => {
                // An interrupted lookup is already eligible for another inspection.
                let reply = driver.inspect_control(action);
                return Ok(self.store.finish_control(self.history, action, reply)?);
            }
            Work::Dispatch(proposal) => self.store.begin_control(self.history, proposal)?,
        };
        let result = self
            .store
            .finish_control(self.history, action, driver.control(action));
        // The store already retained an unmatched reply for inspection.
        // A missing target requires fresh facts before another control step.
        if let Err(error) = result
            && !matches!(
                error,
                StoreFailure::UnmatchedReply | StoreFailure::UnmatchedBinding
            )
        {
            self.retry_inspection(action)?;
        }
        Ok(result?)
    }

    /// Correlate a late control notification without granting a new delivery.
    pub fn observe(&self, report: Report) -> Result<Progress, WorkerError> {
        Ok(self.store.record_control(self.history, report)?)
    }

    /// Reschedule a failed result commit using its original key. This makes no
    /// driver call. A committed result takes precedence over the fallback.
    pub fn retry_inspection(&self, action: Action) -> Result<Progress, WorkerError> {
        if action.history != self.history {
            return Err(StoreFailure::WrongEpoch.into());
        }
        let unknown = Report {
            action,
            outcome: Outcome::Unknown,
        };
        self.store
            .finish_control(self.history, action, unknown)
            .map_err(|cause| match cause {
                StoreFailure::UnmatchedReply | StoreFailure::UnmatchedBinding => cause.into(),
                _ => WorkerError::RetryInspection { action, cause },
            })
    }
}
