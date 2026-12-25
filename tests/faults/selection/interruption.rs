//! The stopping process can die after the replacement grant. Only the stop
//! remains inspectable, and late priority evidence cannot release the files.

use super::*;
use ito_ports::{
    acceptance::EngineService,
    control::{Child, Outcome, Proposal, Report},
};
use std::num::NonZeroU64;

#[test]
fn killing_the_host_inside_an_interrupting_stop_preserves_only_the_stop_for_lookup() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let history = host.history;
    let dir = tempfile::tempdir().expect("managed directory");
    let root = Root::register(dir.path(), history.profile).expect("root");
    let driver = Driver::new(host.session);
    let binding = bind(&host, client, &root, &driver);
    let task = binding.attempt.execution.task;
    let requested = request(client, &host.snapshot(client.scope, task), 2);
    let input = SelectionInput::new(binding, choice()).expect("choice");
    let key = input.choice().key();
    let receipt = host
        .files(&root)
        .select(requested, input)
        .expect("accepted");
    let (_, group, targets) = host
        .store
        .selection_files(history, binding, key)
        .expect("targets");
    let lease = PayloadLease::acquire(&root, group.clone(), targets).expect("pins");
    let current = host.snapshot(client.scope, task);
    let proposal = Proposal::for_binding(&current, binding).expect("select");
    let action = host
        .store
        .begin_selection(history, proposal, &lease)
        .expect("grant");
    driver.apply(action, lease.into_handle());
    assert_eq!(
        host.store.finish_control(
            history,
            action,
            Report {
                action,
                outcome: Outcome::Unknown,
            }
        ),
        Ok(Progress::Uncertain)
    );
    host.service
        .submit(client.remove(3, task, receipt.control_version))
        .expect("remove");
    let removed = host.snapshot(client.scope, task);
    let totals = db.totals();
    host.close();
    root.close();

    let (issuer, message) = process::intercept(&db.path(), dir.path(), task);
    assert_single_action(&db, action, "interrupted");
    let stop_id: NonZeroU64 = db
        .reader()
        .query_row(
            "SELECT control_id FROM control_actions WHERE kind='stop' AND state='dispatching'",
            [],
            |row| row.get(0),
        )
        .expect("committed stop");
    assert_eq!(message, format!("STOP {stop_id}"));
    issuer.kill();

    let host = db.reopen();
    let root = Root::register(dir.path(), history.profile).expect("reopen root");
    let stop = Action {
        id: stop_id,
        kind: ActionKind::Stop,
        ..action
    };
    let late = Report {
        action,
        outcome: Outcome::Selected {
            enabled: ENABLED.to_vec(),
        },
    };
    assert_eq!(host.controls(&driver).observe(late), Ok(Progress::Idle));
    assert_eq!(host.snapshot(client.scope, task), removed);
    assert_eq!(db.totals(), totals);
    assert_eq!(
        host.store
            .control_snapshot(history, binding)
            .expect("facts")
            .pending,
        Some(Pending::Inspect {
            action: stop,
            offset: 0
        })
    );
    assert_eq!(host.files(&root).release(task), Ok(false));
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    let _handoff = ISSUER_STARTS.write().expect("no issuer starting");
    driver.close();
    let sealed = Report {
        action: stop,
        outcome: Outcome::stopping(vec![Child {
            lifetime: binding.id,
            native: NonZeroU64::MIN,
            stopped: true,
            closed: true,
            detached: true,
        }]),
    };
    assert_eq!(
        host.store.finish_control(history, stop, sealed),
        Ok(Progress::Drained)
    );
    assert_eq!(host.files(&root).release(task), Ok(true));
    assert!(host.snapshot(client.scope, task).is_released());
}
