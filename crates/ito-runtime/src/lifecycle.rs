//! Execute one control effect or one read-only lookup, outside the writer.

use ito_domain::Binding;
use ito_engine::lifecycle::{Work, plan};
use ito_ports::{
    lifecycle::{Action, Failure, LifecycleDriver, LifecycleStore, Outcome, Progress, Report},
    service::History,
    store::StoreFailure,
};

/// Reconcile a verified lifetime with the latest durable intent. After a
/// lost answer a subsequent call polls the original operation. The host
/// schedules another step if the intent changed during a driver call.
/// On [`Failure::RetryInspection`] retain the action for [`retry_inspection`].
pub fn drive(
    store: &impl LifecycleStore,
    history: History,
    binding: Binding,
    driver: &dyn LifecycleDriver,
) -> Result<Progress, Failure> {
    drive_available(store, history, binding, Some(driver))
}

/// Leave every unresolved control and claim intact while the original
/// adapter is missing. A different session cannot adopt the old binding.
pub fn drive_available(
    store: &impl LifecycleStore,
    history: History,
    binding: Binding,
    driver: Option<&dyn LifecycleDriver>,
) -> Result<Progress, Failure> {
    let session = binding.attempt.execution.session;
    let driver = driver.ok_or(Failure::DriverNotBuilt(session))?;
    if session != driver.session() {
        return Err(Failure::WrongSession);
    }
    let action = match plan(binding, store.lifecycle(history, binding)?)? {
        Work::Idle => return Ok(Progress::Idle),
        Work::Inspect(action) => {
            // An interrupted lookup is already eligible for another inspection.
            return store.finish_control(history, action, driver.inspect_control(action));
        }
        Work::Dispatch(proposal) => store.begin_control(history, proposal)?,
    };
    let result = store.finish_control(history, action, driver.control(action));
    if matches!(result, Err(Failure::Storage(_))) {
        retry_inspection(store, history, action)?;
    }
    result
}

/// Relinquish the failed caller's delivery using its original action key.
/// Retry on [`Failure::RetryInspection`] after storage recovers. This does
/// no driver I/O. A committed result takes precedence over the fallback.
/// Once recorded, [`drive`] can inspect the action without restarting.
pub fn retry_inspection(
    store: &impl LifecycleStore,
    history: History,
    action: Action,
) -> Result<Progress, Failure> {
    if action.history != history {
        return Err(Failure::Storage(StoreFailure::WrongEpoch));
    }
    store
        .finish_control(
            history,
            action,
            Report {
                action,
                outcome: Outcome::Unknown,
            },
        )
        .map_err(|error| match error {
            Failure::Storage(cause) => Failure::RetryInspection { action, cause },
            other => other,
        })
}
