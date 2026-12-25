//! A sealed checkpoint belongs only to its confirmed choice. The writer can
//! lose a later priority reply even after completing the physical recheck.

use super::*;
use ito_domain::{Desired, SelectionStatus};
use ito_ports::{
    control::{ActionKind, ControlDriver, ControlStore, Outcome, Pending, StopPageRequest},
    files::FileRoot,
};
use ito_runtime::WorkerError;

pub(super) fn hold(
    host: &Host,
    driver: &Libtorrent<WriteHandle>,
    binding: Binding,
    choice: &Selection,
) -> ! {
    let inspect = || {
        host.store
            .control_snapshot(host.history, binding)
            .expect("pending control")
    };
    let before = inspect();
    let Some(Pending::Inspect { action, offset: 0 }) = before.pending else {
        panic!("a returned select must be inspectable")
    };
    assert_eq!(action.kind, ActionKind::Select(choice.key()));
    let page = StopPageRequest {
        offset: 0,
        limit: 1,
    };
    // The actual writer acknowledges the new priorities. Kill this host
    // before it can submit that readback to the control store.
    let reply = wait(|| {
        let report = driver.inspect_control(action, page);
        (report.outcome != Outcome::Unknown).then_some(report)
    });
    assert_eq!(reply.action, action);
    assert_eq!(
        reply.outcome,
        Outcome::Selected {
            enabled: choice.priorities(choice.manifest()).expect("priorities")
        }
    );
    assert_eq!(driver.have(binding, 0), Ok(true));
    assert_eq!(driver.have(binding, 1), Ok(false));
    let after = inspect();
    assert_eq!(after.task, before.task);
    assert_eq!(after.pending, before.pending);
    barrier(action.id.get())
}

#[test]
fn losing_both_writer_and_issuer_cannot_turn_an_unanswered_change_into_an_inherited_choice() {
    let db = Database::temporary();
    let dir = tempfile::tempdir().expect("root");
    let host = db.create();
    let client = host.client(1);
    let history = host.history;
    let root = Root::register(dir.path(), history.profile).expect("register");
    let task = host
        .files(&root)
        .create(client.create(1, 2, 3), &targets())
        .expect("claim")
        .task;
    let group = host.store.manifest(history, task).expect("group");
    root.close();
    host.close();
    let number = interrupt("unanswered", &db, dir.path(), task, |action| {
        assert!(matches!(
            WriteHandle::attach(dir.path(), history.profile, &group),
            Err(StoreFailure::Busy)
        ));
        action
    });
    let totals = db.totals();
    let host = db.reopen();
    let client = host.client(1);
    let root = Root::register(dir.path(), history.profile).expect("same root");
    // Physical exclusion is gone, but this is a user choice, not a restart
    // reapplying the exact selection from an inherited checkpoint.
    drop(root.drain(&group).expect("writer exited"));
    let before = host.snapshot(client.scope, task);
    let binding = before.writers().bindings().next().expect("original");
    let previous = before.confirmed_selection().expect("old selection");
    let Some(SelectionStatus::Pending(next)) = before.selection() else {
        panic!("late priorities became durable without an acknowledgement")
    };
    assert!(!before.rechecking());
    assert_eq!(before.checkpoint_serial().expect("old checkpoint").get(), 1);
    assert_eq!(previous.selection_version.get(), 1);
    assert_eq!(next.selection_version.get(), 2);
    let inspect = || {
        host.store
            .control_snapshot(history, binding)
            .expect("same action")
            .pending
    };
    let pending = inspect();
    let Some(Pending::Inspect { action, offset: 0 }) = pending else {
        panic!("missing inspection")
    };
    assert_eq!(action.id, number);
    assert_eq!(action.kind, ActionKind::Select(next));
    assert_eq!(action.binding, binding);
    let old = binding.attempt.execution.session;
    let fresh = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("new instance"),
        ..old
    };
    let driver = wait(|| {
        match Libtorrent::<WriteHandle>::new(
            fresh,
            history,
            before.download(),
            next.manifest_id,
            pieces::metadata(),
            64,
        ) {
            Ok(driver) => Some(driver),
            Err(DriverError::Pending) => None,
            Err(error) => panic!("new registration: {error:?}"),
        }
    });
    assert_eq!(
        host.checkpoints(&driver).restart(task, fresh, &root),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(
        host.controls(&driver).drive_selection(binding, &root),
        Err(WorkerError::DriverNotBuilt(old))
    );
    assert_eq!(driver.pump(binding), Err(DriverError::Unauthorized));
    assert_eq!(inspect(), pending);
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(db.totals(), totals);
    let remove = client.remove(6, task, before.control_version());
    host.service.submit(remove).expect("remove intent");
    let removed = host.snapshot(client.scope, task);
    assert_eq!(removed.desired(), Desired::Removed);
    let stopped = db.totals();
    assert_eq!(db.stops(), [binding.id.get()]);
    assert_eq!(stopped.events, totals.events + 1);
    assert_eq!((stopped.claims, stopped.executions), (1, 1));
    assert_eq!(
        host.controls(&driver).drive(binding),
        Err(WorkerError::DriverNotBuilt(old))
    );
    assert_eq!(host.files(&root).release(task), Ok(false));
    assert_eq!(host.snapshot(client.scope, task), removed);
    assert_eq!(db.totals(), stopped);
    driver.close().expect("unbound driver");
    root.close();
    host.close();
}
