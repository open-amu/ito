//! An oversized synchronous reply cannot replace the authorized action
//! key, even if the transaction scheduling inspection also fails.

use std::cell::Cell;

use ito_contracts::Offline;
use ito_ports::{
    control::{Pending, Progress},
    store::StoreFailure,
};
use ito_runtime::WorkerError;

use super::{commit::abort_control_updates, *};

#[test]
fn a_failed_fallback_preserves_the_issued_key_until_bounded_pages_arrive() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let task = binding.attempt.execution.task;
    let limit = host.scheduler.stop_child_limit();
    let total = limit + 1;
    let members: Vec<_> = (1..=u64::try_from(total).expect("small inventory"))
        .map(|key| complete(key, key))
        .collect();
    let issued = Cell::new(None);
    let driver = Driver {
        session: host.session,
        answer: |mut action: Action, poll: bool| {
            if poll {
                assert_eq!(issued.get(), Some(action));
            } else {
                assert_eq!(issued.replace(Some(action)), None);
            }
            action.id = NonZeroU64::MAX;
            report(action, Outcome::stopping(members.clone()))
        },
    };
    let fault = abort_control_updates(&db);
    let controls = host.controls(&driver);
    let result = controls.drive(binding);
    let action = issued.get().expect("sent once");
    assert_eq!(
        result,
        Err(WorkerError::RetryInspection {
            action,
            cause: StoreFailure::Unavailable,
        })
    );
    let pending = || {
        host.store
            .control_snapshot(host.history, binding)
            .expect("stop")
            .pending
    };
    assert_eq!(pending(), Some(Pending::Dispatching));
    fault
        .execute_batch("DROP TRIGGER abort_control")
        .expect("repair");
    assert_eq!(controls.retry_inspection(action), Ok(Progress::Uncertain));
    assert_eq!(
        controls.drive(binding),
        Err(WorkerError::StopReportTooLarge {
            action: Box::new(action),
            actual: total,
            limit,
        })
    );
    assert_eq!(pending(), Some(Pending::Inspect { action, offset: 0 }));
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 0);
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));

    let observe = |offset, children| {
        controls.observe(report(
            action,
            Outcome::Stopping {
                total,
                offset,
                children,
            },
        ))
    };
    assert_eq!(
        observe(limit, members[limit..].to_vec()),
        Ok(Progress::Paging)
    );
    assert_eq!(observe(0, members[..limit].to_vec()), Ok(Progress::Drained));
    assert_eq!(controls.drive(binding), Ok(Progress::Idle));
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
}
