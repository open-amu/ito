//! A sealed checkpoint belongs only to its confirmed choice. The writer can
//! lose a later priority reply even after completing the physical recheck.

#[path = "continued.rs"]
mod continued;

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
        choice.priorities(choice.manifest()).expect("extended"),
        [true, true, false]
    );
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

struct Crash {
    db: Database,
    dir: ManagedDir,
    host: Host,
    client: Client,
    root: Root,
    proof: exit::Exit,
    number: NonZeroU64,
    binding: Binding,
    fresh: Session,
    driver: Libtorrent<WriteHandle>,
}

fn kill(case: &str) -> Crash {
    let db = Database::temporary();
    let dir = ManagedDir::new().expect("root");
    let host = db.create();
    let client = host.client(1);
    let history = host.history;
    let original = host.session;
    let root = Root::register(dir.path(), history.profile).expect("register");
    let task = host
        .files(&root)
        .create_with_metainfo(
            client.create(1, 2, 3),
            &targets(),
            extract("change").0.metainfo_bytes(),
        )
        .expect("claim")
        .task;
    let group = host.store.manifest(history, task).expect("group");
    root.close();
    host.close();
    let (number, identity) = supervise(case, &db, dir.path(), task, |action| {
        (case == "paging"
            || matches!(
                WriteHandle::attach(dir.path(), history.profile, &group),
                Err(StoreFailure::Busy)
            ))
        .then_some(action)
    });
    assert_eq!(identity, Some(exit::identity(history, original)));
    let proof = exit::Exit::reaped(history, original);
    let number = number.expect("original group was exclusively held");
    let host = db.reopen_after_kill();
    let client = host.client(1);
    let root = crash::register_after_kill(dir.path(), history.profile);
    #[cfg(windows)]
    crash::drain_after_kill(&root, &group);
    let before = host.snapshot(client.scope, task);
    let binding = before.writers().bindings().next().expect("original");
    assert_eq!(binding.attempt.execution.session, original);
    let (fresh, driver) = inheritance::successor(
        &host,
        &before,
        ManifestId::new(71).expect("layout"),
        &pieces::metadata(),
    );
    Crash {
        db,
        dir,
        host,
        client,
        root,
        proof,
        number,
        binding,
        fresh,
        driver,
    }
}

fn unanswered() -> Crash {
    let crash = kill("unanswered");
    let Crash {
        db,
        host,
        client,
        root,
        number,
        binding,
        fresh,
        driver,
        ..
    } = &crash;
    let (number, binding, fresh) = (*number, *binding, *fresh);
    let history = host.history;
    let task = binding.attempt.execution.task;
    let group = host.store.manifest(history, task).expect("group");
    let totals = db.totals();
    // Physical exclusion is gone, but this is a user choice, not a restart
    // reapplying the exact selection from an inherited checkpoint.
    root.drain(&group).expect("writer exited").close();
    let before = host.snapshot(client.scope, task);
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
    assert_eq!(
        host.checkpoints(driver).restart(task, fresh, root),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(
        host.controls(driver).drive_selection(binding, root),
        Err(WorkerError::DriverNotBuilt(old))
    );
    assert_eq!(driver.pump(binding), Err(DriverError::Unauthorized));
    assert_eq!(inspect(), pending);
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(db.totals(), totals);
    crash
}

#[test]
fn losing_both_writer_and_issuer_cannot_turn_an_unanswered_change_into_an_inherited_choice() {
    let Crash {
        db,
        host,
        client,
        root,
        proof,
        binding,
        driver,
        dir,
        ..
    } = unanswered();
    let old = binding.attempt.execution.session;
    let task = binding.attempt.execution.task;
    let before = host.snapshot(client.scope, task);
    let totals = db.totals();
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
    proof.release(&db, host, client, root, driver, binding);
    dir.close().expect("private files");
}

fn removed(case: &str) {
    let Crash {
        db,
        dir,
        host,
        client,
        root,
        proof,
        number,
        binding,
        driver,
        ..
    } = kill(case);
    let view = host
        .store
        .control_snapshot(host.history, binding)
        .expect("pending stop");
    assert_eq!(view.task.desired(), Desired::Removed);
    assert_eq!(view.task.checkpoint_serial(), None);
    proof.release(&db, host, client, root, driver, binding);
    if case == "paging" {
        removal::verify(&db, binding, view.pending, number);
    } else {
        assert_eq!(binding.id.get(), number.get());
        assert_eq!(view.pending, None);
    }
    dir.close().expect("private files");
}

#[test]
fn a_removed_writer_killed_before_stop_dispatch_can_release_its_claim() {
    removed("removing");
}

#[test]
fn a_removed_writer_killed_mid_page_can_release_without_accepting_late_reports() {
    removed("paging");
}

#[test]
fn an_unanswered_change_after_exit_can_recheck_the_last_confirmed_choice() {
    continued::verify(unanswered());
}
