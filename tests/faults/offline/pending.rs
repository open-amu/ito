//! The issuer can die after delivery but before recording a reply. Keep the
//! actual writer alive. A pending user selection cannot authorize a new writer.

use super::*;
use ito_contracts::Totals;
use ito_domain::SelectionStatus;
use ito_ports::{
    control::{
        Action, ActionKind, ControlStore, Outcome, Pending, Proposal, SelectionControlStore,
        SelectionDriver,
    },
    delivery::DeliveryStore,
    files::{FileRoot, PayloadLease},
};

pub(super) fn issue(host: &Host, path: &Path, id: TaskId) -> ! {
    let history = host.history;
    let root = Root::register(path, history.profile).expect("root");
    let task = host
        .store
        .delivery_snapshot(history, id)
        .expect("read")
        .expect("task")
        .task;
    let binding = task.writers().bindings().next().expect("original writer");
    let Some(SelectionStatus::Pending(key)) = task.selection() else {
        panic!("selection must remain unconfirmed")
    };
    let (choice, base, files) = host
        .store
        .selection_files(history, binding, key)
        .expect("pins");
    assert_eq!(choice.files(), [file(1), file(2)]);
    let lease = PayloadLease::acquire(&root, base, files).expect("issuer pins");
    let proposal = Proposal::for_binding(&task, binding).expect("resume requires selection");
    let grant = host
        .store
        .begin_selection(history, proposal, &lease)
        .expect("one grant");
    assert_eq!(grant.kind, ActionKind::Select(key));
    barrier(grant.id.get())
}

#[test]
fn a_killed_selection_issuer_leaves_one_inspectable_change_and_no_old_read() {
    let mut t = Trial::new(pieces::metadata(), 64);
    let initial = t.choose(&[file(2)]);
    let task = t.accept(2, initial.clone());
    let id = task.execution().task;
    let binding = t.binding;
    let history = t.host.history;
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("retained");
    assert_eq!(t.settle().piece, PieceState::Idle);
    let old = PieceRequest {
        file: initial.files()[0],
        binding,
        selection: initial.key(),
        range: None,
        read_id: ReadId::new(1).expect("waiting"),
        index: 1,
    };
    t.driver.request_piece(old, 0).expect("missing tail");
    assert_eq!(t.driver.poll_piece(old), Ok(None));
    reselection::pause(&t, 3);
    let next = initial
        .replace(
            initial.manifest_id(),
            initial.selection_version(),
            &[file(1), file(2)],
        )
        .expect("extend");
    let input = SelectionInput::new(binding, next.clone()).expect("files");
    let request = t.request(4);
    let receipt = t
        .host
        .files(&t.root)
        .select(request.clone(), input.clone())
        .expect("reserve");
    t.host
        .service
        .submit(t.client.resume(5, id, t.snapshot().control_version()))
        .expect("run");
    let before = t.snapshot();
    let totals = t.db.totals();
    let key = next.key();
    assert_eq!(before.selection(), Some(SelectionStatus::Pending(key)));
    let (choice, group, files) = t
        .host
        .store
        .selection_files(history, binding, key)
        .expect("targets");
    assert_eq!(choice, next);
    let lease = PayloadLease::acquire(&t.root, group.clone(), files).expect("receiver pins");
    t.root.close();
    t.host.close();
    // The pipe carries only the committed action number. Each process
    // independently retrieves and pins the exact group for this binding.
    let (report, blocked) = interrupt("pending", &t.db, t.dir.path(), id, |number| {
        let action = Action {
            history,
            binding,
            id: number,
            kind: ActionKind::Select(key),
            legacy_stop_attempt: None,
        };
        (
            t.driver.select(action, &next, lease.into_handle()),
            t.driver.poll_piece(old),
        )
    });
    assert_eq!(report.outcome, Outcome::Unknown);
    assert_eq!(blocked, Err(StoreFailure::StalePlan));
    let action = report.action;
    t.host = t.db.reopen_after_kill();
    t.root = crash::register_after_kill(t.dir.path(), history.profile);
    assert_eq!(t.root.drain(&group).err(), Some(StoreFailure::Busy));
    assert_eq!(t.host.files(&t.root).select(request, input), Ok(receipt));
    let unresolved = t
        .host
        .store
        .control_snapshot(history, binding)
        .expect("inspect");
    assert_eq!(
        unresolved.pending,
        Some(Pending::Inspect { action, offset: 0 })
    );
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.drive(), Progress::Applied);
    let confirmed = t.snapshot();
    assert_eq!(confirmed.selection(), Some(SelectionStatus::Confirmed(key)));
    assert_eq!(confirmed.control_version(), before.control_version());
    assert_eq!(confirmed.revision().get(), before.revision().get() + 1);
    assert_eq!(
        t.db.totals(),
        Totals {
            events: totals.events + 1,
            ..totals
        }
    );
    assert!(t.settle().paused);
    assert_eq!(t.driver.have(binding, 0), Ok(true));
    assert_eq!(t.driver.have(binding, 1), Ok(false));
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    assert_eq!(t.driver.poll_piece(old), Err(StoreFailure::Unauthorized));
    t.driver
        .submit_piece(&t.snapshot(), 1, b"aaatail".to_vec())
        .expect("new tail");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.poll_piece(old), Err(StoreFailure::Unauthorized));
    let fresh = PieceRequest {
        selection: key,
        read_id: ReadId::new(2).expect("fresh"),
        ..old
    };
    t.driver.request_piece(fresh, 0).expect("authorized");
    assert_eq!(
        wait(|| t.driver.poll_piece(fresh).expect("current read")),
        b"aaatail"
    );
    t.driver.close().expect("retire original writer");
}
