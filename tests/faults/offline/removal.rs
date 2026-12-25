//! Separate physical shutdown from delivery of the sealed child ledger.
//! A lost page must not be reconstructed from the remaining files.

use super::*;
use ito_ports::control::{
    Action, ActionKind, Child, ControlDriver, ControlStore, Outcome, Pending, Proposal, Report,
    StopPageRequest,
};

pub(super) fn hold(
    host: &Host,
    driver: &Libtorrent<WriteHandle>,
    client: Client,
    binding: Binding,
    case: &str,
) -> ! {
    let task_id = binding.attempt.execution.task;
    let snapshot = || host.snapshot(client.scope, task_id);
    host.service
        .submit(client.remove(3, task_id, snapshot().control_version()))
        .expect("remove");
    if case == "removing" {
        barrier(binding.id.get());
    }
    let stop = Proposal::for_binding(&snapshot(), binding).expect("stop");
    let action = host.store.begin_control(host.history, stop).expect("grant");
    let report = driver.control(
        action,
        StopPageRequest {
            offset: 0,
            limit: 1,
        },
    );
    let Outcome::Stopping {
        total,
        offset,
        children,
    } = &report.outcome
    else {
        panic!("expected a sealed ledger");
    };
    assert_eq!((*total, *offset, children.len()), (3, 0, 1));
    assert!(children[0].drained());
    assert_eq!(
        host.store.finish_control(host.history, action, report),
        Ok(Progress::Paging)
    );
    let request = StopPageRequest {
        offset: 1,
        limit: 1,
    };
    assert_eq!(driver.inspect_control(action, request), second(action));
    barrier(action.id.get())
}

// Match the late report to the actual inspector's reply before termination.
fn second(action: Action) -> Report {
    Report {
        action,
        outcome: Outcome::Stopping {
            total: 3,
            offset: 1,
            children: vec![Child {
                lifetime: BindingId::new(2).expect("second"),
                native: NonZeroU64::new(2).expect("second"),
                stopped: true,
                closed: true,
                detached: true,
            }],
        },
    }
}

pub(super) fn verify(
    db: &Database,
    binding: Binding,
    pending: Option<Pending>,
    number: NonZeroU64,
) {
    let Some(Pending::Inspect { action, offset: 1 }) = pending else {
        panic!("the missing page must still be outstanding");
    };
    assert_eq!(action.binding, binding);
    assert_eq!(action.kind, ActionKind::Stop);
    assert_eq!(action.id, number);
    let host = db.reopen();
    let totals = db.totals();
    let inspect = || {
        host.store
            .control_snapshot(host.history, binding)
            .expect("original")
    };
    let old = inspect();
    assert!(old.retired);
    assert!(old.task.is_released());
    assert_eq!(
        host.store.record_control(host.history, second(action)),
        Ok(Progress::Idle)
    );
    let after = inspect();
    assert_eq!(after.task, old.task);
    assert_eq!(after.pending, old.pending);
    assert_eq!(db.totals(), totals);
    host.close();
}
