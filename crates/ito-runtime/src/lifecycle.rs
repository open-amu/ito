//! Execute one control effect or one read-only lookup, outside the writer.

use ito_domain::Binding;
use ito_engine::lifecycle::{Work, plan};
use ito_ports::{
    lifecycle::{Failure, LifecycleDriver, LifecycleStore, Outcome, Progress, Report},
    service::History,
};

/// Reconcile a verified lifetime with the latest durable intent. After a
/// lost answer a subsequent call polls the original operation. The host
/// schedules another step if the intent changed during a driver call.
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
    let (action, report) = match plan(binding, store.lifecycle(history, binding)?)? {
        Work::Idle => return Ok(Progress::Idle),
        Work::Inspect(action) => (action, driver.inspect_control(action)),
        Work::Dispatch(proposal) => {
            let action = store.begin_control(history, proposal)?;
            (action, driver.control(action))
        }
    };
    let result = store.finish_control(history, action, report);
    if matches!(result, Err(Failure::Storage(_))) {
        // The call may have run. Leave a read-only lookup rather than a
        // permanently owned delivery if the store can still accept writes.
        // A committed response is never overwritten by this observation.
        let _ = store.finish_control(
            history,
            action,
            Report {
                action,
                outcome: Outcome::Unknown,
            },
        );
    }
    result
}
