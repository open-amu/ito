//! A notification must identify the exact action, not just a reusable
//! native number, binding key or request from a prior storage history.

use ito_contracts::Offline;
use ito_domain::{Attempt, Generation, InstanceEpoch, InstanceId};
use ito_ports::{
    control::{ActionKind, Pending, Progress},
    store::{StoreEpoch, StoreFailure},
};

use ito_runtime::WorkerError;

use super::*;

#[test]
fn wrong_keys_are_recorded_separately_and_replayed_reports_are_idempotent() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let id = binding.attempt.execution.task;
    let snapshot = host.snapshot(client.scope, id);
    let mut wrong = [action; 8];
    wrong[0].binding.attempt.execution.session.epoch = InstanceEpoch::new(7).expect("old session");
    wrong[1].binding.attempt.execution.generation = Generation::new(2).expect("generation");
    wrong[2].binding.attempt.execution.session.instance = InstanceId::new(1).expect("instance");
    wrong[3].binding.attempt.number = Attempt::new(2).expect("different attempt");
    wrong[4].binding.id = BindingId::new(11).expect("wrong lifetime");
    wrong[5].id = NonZeroU64::new(8).expect("wrong control");
    wrong[6].kind = ActionKind::Pause;
    wrong[7].history.epoch = StoreEpoch::new(22).expect("wrong store");
    for echoed in wrong.into_iter().chain(wrong) {
        let invalid = report(echoed, Outcome::stopping(vec![complete(91, 10)]));
        assert_eq!(
            host.controls(&Offline).observe(invalid),
            Err(WorkerError::UnmatchedReply)
        );
    }
    assert_eq!(host.snapshot(client.scope, id), snapshot);
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 8);
    assert_eq!(
        count(&db, "SELECT count(*) FROM bindings WHERE active=1"),
        1
    );
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 0);
    let valid = report(action, Outcome::stopping(vec![complete(91, 10)]));
    for _ in 0..2 {
        assert_eq!(
            host.controls(&Offline).observe(valid.clone()),
            Ok(Progress::Drained)
        );
    }
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 1);
}

#[test]
fn a_misdirected_synchronous_answer_only_enables_lookup_for_the_sender() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let mut other = host.session;
    other.epoch = InstanceEpoch::new(10).expect("new session");
    let driver = Driver {
        session: other,
        answer: |_, _| panic!("wrong driver called"),
    };
    assert_eq!(
        host.controls(&driver).drive(binding),
        Err(WorkerError::DriverNotBuilt(host.session))
    );
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 0);
    let driver = Driver {
        session: host.session,
        answer: |mut action: Action, poll: bool| {
            if !poll {
                action.binding.id = BindingId::new(88).expect("other writer");
            }
            report(action, Outcome::stopping(vec![complete(91, 10)]))
        },
    };
    assert_eq!(
        host.controls(&driver).drive(binding),
        Err(WorkerError::UnmatchedReply)
    );
    assert!(matches!(
        host.store
            .control_snapshot(host.history, binding)
            .expect("pending")
            .pending,
        Some(Pending::Inspect { .. })
    ));
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 1);
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Drained));
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM attempts WHERE dispatch_revision IS NULL"
        ),
        1
    );
}

#[test]
fn restored_stop_rejects_old_pushes_and_uses_a_fresh_lookup() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let action = start(&host, binding);
    let copy = Database::temporary();
    host.store.backup(&copy.path()).expect("backup");
    host.close();
    let restored = copy.restore();
    let reply = report(action, Outcome::stopping(vec![complete(1, 4)]));
    assert_eq!(
        restored
            .store
            .record_control(restored.history, reply.clone()),
        Err(StoreFailure::UnmatchedReply)
    );
    let driver = Driver {
        session: restored.session,
        answer: |asked, poll: bool| {
            assert!(poll);
            assert_eq!(asked, action);
            reply.clone()
        },
    };
    assert_eq!(
        restored.controls(&driver).drive(binding),
        Ok(Progress::Drained)
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM bindings WHERE active=1"),
        1
    );
    assert_eq!(
        count(&copy, "SELECT count(*) FROM bindings WHERE active=1"),
        0
    );
}

#[test]
fn missing_driver_preserves_pending_calls_and_the_claim() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let missing = Err(WorkerError::DriverNotBuilt(host.session));
    assert_eq!(host.controls(&Offline).drive(binding), missing);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 0);
    let action = start(&host, binding);
    host.close();
    let host = db.reopen();
    assert_eq!(host.controls(&Offline).drive(binding), missing);
    let pending = host
        .store
        .control_snapshot(host.history, binding)
        .expect("pending")
        .pending;
    assert_eq!(pending, Some(Pending::Inspect { action, offset: 0 }));
    assert_eq!(db.totals().claims, 1);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
}

#[test]
fn unregistered_control_targets_fail_before_a_driver_call_or_reply_record() {
    let (db, host, client, binding) = setup();
    let task_id = binding.attempt.execution.task;
    let before = host.snapshot(client.scope, task_id);
    let driver = Driver {
        session: host.session,
        answer: |_, _| panic!("unregistered target reached driver"),
    };
    let mut foreign = [binding; 3];
    foreign[0].id = BindingId::new(11).expect("unknown writer");
    foreign[1].attempt.execution.generation = Generation::new(2).expect("another execution");
    foreign[2].attempt.execution.task = ito_domain::TaskId::new(12).expect("unknown task");
    for target in foreign {
        assert_eq!(
            host.controls(&driver).drive(target),
            Err(WorkerError::Storage(StoreFailure::UnmatchedBinding))
        );
    }
    assert_eq!(host.snapshot(client.scope, task_id), before);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM unmatched_controls"), 0);
    assert_eq!(db.totals().claims, 1);
}
