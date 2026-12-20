//! A bounded, synchronous reconciliation pass. The host controls the page
//! budget and wakeups. A driver or survey never runs under the store lock.

use std::num::NonZeroU16;

use ito_domain::{Session, TaskId};
use ito_engine::recovery::{bindings, classify};
use ito_ports::{
    delivery::{DeliveryStore, RecoveryStore},
    driver::{CreateDriver, RecoverySurvey},
    lifecycle::{Failure, LifecycleDriver, LifecycleStore},
};

use crate::{DeliveryError, Dispatcher, lifecycle};

pub use ito_engine::recovery::RecoveryState;

/// Capabilities required for an original backend session.
pub trait RecoveryDriver: CreateDriver + LifecycleDriver {}
impl<T: CreateDriver + LifecycleDriver> RecoveryDriver for T {}

/// One task's result. A missing driver does not prevent other sessions
/// from being reconciled in the same page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recovered {
    /// Resume a page after the last task returned.
    pub task: TaskId,
    /// Recheck a successful hint before scheduling further work. Keep all
    /// errors for a failed task so the host can retry each failed inspection.
    pub state: Result<RecoveryState, Vec<DeliveryError>>,
}

impl<S: RecoveryStore> Dispatcher<S> {
    /// Survey the entire profile outside the writer. An inconclusive survey
    /// keeps the barrier closed even for tasks created after restoration.
    pub fn verify_restore(&self, survey: &dyn RecoverySurvey) -> Result<bool, DeliveryError> {
        let Some(watermark) = self.store.recovery_watermark(self.history)? else {
            return Ok(true);
        };
        let Some(inventory) = survey.survey(self.history) else {
            return Ok(false);
        };
        Ok(self
            .store
            .verify_inventory(self.history, watermark, inventory)?)
    }
}

impl<S: RecoveryStore + DeliveryStore + LifecycleStore> Dispatcher<S> {
    /// Scan at most `limit` tasks in key order. Pass None for the first page
    /// and stop at an empty page. Schedule further passes for due lookups.
    /// Only failure to enumerate the page returns an outer error. Each task
    /// keeps its cursor even on failure. Never create automatically.
    pub fn recover_page<'a>(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
        resolve: impl Fn(Session) -> Option<&'a dyn RecoveryDriver>,
    ) -> Result<Vec<Recovered>, DeliveryError> {
        let ids = self.store.recovery_page(self.history, after, limit)?;
        let mut page = Vec::with_capacity(ids.len());
        for task in ids {
            let state = self.recover_one(task, &resolve);
            page.push(Recovered { task, state });
        }
        Ok(page)
    }

    fn recover_one<'a>(
        &self,
        id: TaskId,
        resolve: &impl Fn(Session) -> Option<&'a dyn RecoveryDriver>,
    ) -> Result<RecoveryState, Vec<DeliveryError>> {
        let session = self
            .snapshot(id)
            .map_err(|e| vec![e])?
            .task
            .execution()
            .session;
        let Some(driver) = resolve(session).filter(|d| d.session() == session) else {
            return Ok(RecoveryState::DriverNotBuilt(session));
        };

        // One corrupt reply must not prevent stopping the other known writers.
        // Refresh after inventory because it can establish new lifetimes.
        let mut errors = Vec::new();
        match self.pending(id) {
            Ok(keys) => {
                for key in keys {
                    if let Err(error) = self.inventory(key, driver) {
                        errors.push(error);
                    }
                }
            }
            Err(error) => errors.push(error),
        }
        match self.snapshot(id) {
            Ok(facts) => {
                for binding in bindings(&facts.task) {
                    if let Err(error) =
                        lifecycle::drive(self.store.as_ref(), self.history, binding, driver)
                    {
                        errors.push(control_error(error));
                    }
                }
            }
            Err(error) => errors.push(error),
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if self.release(id).map_err(|e| vec![e])? {
            return Ok(RecoveryState::Released);
        }
        Ok(classify(&self.snapshot(id).map_err(|e| vec![e])?))
    }
}

fn control_error(error: Failure) -> DeliveryError {
    match error {
        Failure::DriverNotBuilt(session) => DeliveryError::DriverNotBuilt(session),
        Failure::WrongSession | Failure::UnmatchedEvidence => DeliveryError::UnmatchedEvidence,
        Failure::Storage(error) => error.into(),
        Failure::RetryInspection { action, cause } => {
            DeliveryError::RetryInspection { action, cause }
        }
    }
}
