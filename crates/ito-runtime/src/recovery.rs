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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recovered {
    /// Resume a page after the last task returned.
    pub task: TaskId,
    /// Recheck this hint before scheduling further work.
    pub state: RecoveryState,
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
    /// and stop at an empty page. Revisit changed or suspended work on a new
    /// signal. Each lookup or control lifetime is polled at most once per
    /// pass. This never invokes create, even for a task proven ready.
    pub fn recover_page<'a>(
        &self,
        after: Option<TaskId>,
        limit: NonZeroU16,
        resolve: impl Fn(Session) -> Option<&'a dyn RecoveryDriver>,
    ) -> Result<Vec<Recovered>, DeliveryError> {
        let ids = self.store.recovery_page(self.history, after, limit)?;
        let mut page = Vec::with_capacity(ids.len());
        for task in ids {
            let session = self.snapshot(task)?.task.execution().session;
            let state = match resolve(session) {
                Some(driver) if driver.session() == session => self.recover_one(task, driver)?,
                _ => RecoveryState::DriverNotBuilt(session),
            };
            page.push(Recovered { task, state });
        }
        Ok(page)
    }

    fn recover_one(
        &self,
        id: TaskId,
        driver: &dyn RecoveryDriver,
    ) -> Result<RecoveryState, DeliveryError> {
        for key in self.pending(id)? {
            self.inventory(key, driver)?;
        }
        let facts = self.snapshot(id)?;
        for binding in bindings(&facts.task) {
            lifecycle::drive(self.store.as_ref(), self.history, binding, driver)
                .map_err(control_error)?;
        }
        if self.release(id)? {
            return Ok(RecoveryState::Released);
        }
        Ok(classify(&self.snapshot(id)?))
    }
}

fn control_error(error: Failure) -> DeliveryError {
    match error {
        Failure::DriverNotBuilt(session) => DeliveryError::DriverNotBuilt(session),
        Failure::WrongSession | Failure::UnmatchedEvidence => DeliveryError::UnmatchedEvidence,
        Failure::Storage(error) => error.into(),
    }
}
