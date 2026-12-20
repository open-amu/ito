//! An opposite intent may commit while a call is blocked, but it cannot
//! reach the driver until the earlier outcome has been resolved.

use ito_domain::Desired;
use ito_ports::{
    lifecycle::{ActionKind, Failure, Pending, Progress},
    store::StoreFailure,
};
use ito_runtime::lifecycle::drive;

use super::*;

#[test]
fn resume_waits_for_pause_evidence_and_replay_keeps_the_latest_phase() {
    let (db, host, client, binding) = setup();
    let id = binding.attempt.execution.task;
    let current = host.snapshot(client.scope, id);
    let pause = host
        .service
        .submit(client.pause(2, id, current.control_version()))
        .expect("pause");
    let delayed = Driver {
        session: host.session,
        answer: |action: Action, poll: bool| {
            assert_eq!(action.kind, ActionKind::Pause);
            assert!(!poll);
            assert_eq!(
                count(
                    &db,
                    "SELECT count(*) FROM control_actions WHERE state='dispatching'"
                ),
                1
            );
            host.service
                .submit(client.resume(3, id, pause.control_version))
                .expect("newer intent");
            let idle = Driver {
                session: host.session,
                answer: |_, _| panic!("overlapping control"),
            };
            assert_eq!(
                drive(host.store.as_ref(), host.history, binding, &idle),
                Ok(Progress::Idle)
            );
            report(action, Outcome::Unknown)
        },
    };
    assert_eq!(
        drive(host.store.as_ref(), host.history, binding, &delayed),
        Ok(Progress::Uncertain)
    );
    let before = host.snapshot(client.scope, id);
    assert_eq!(before.desired(), Desired::Run);
    assert!(!before.writers().all_paused());
    let Some(Pending::Inspect(original)) = host
        .store
        .lifecycle(host.history, binding)
        .expect("pending")
        .pending
    else {
        panic!("pause lookup expected")
    };
    host.close();

    let host = db.reopen();
    let driver = Driver {
        session: host.session,
        answer: |action: Action, poll: bool| {
            if poll {
                assert_eq!(action, original);
            } else {
                assert_eq!(action.kind, ActionKind::Resume);
                assert_ne!(action.id, original.id);
            }
            report(action, Outcome::Applied)
        },
    };
    assert_eq!(
        drive(host.store.as_ref(), host.history, binding, &driver),
        Ok(Progress::Applied)
    );
    let paused = host.snapshot(client.scope, id);
    assert!(paused.writers().all_paused());
    assert_eq!(paused.desired(), Desired::Run);
    assert_eq!(paused.revision().get(), before.revision().get() + 1);
    assert_eq!(
        drive(host.store.as_ref(), host.history, binding, &driver),
        Ok(Progress::Applied)
    );
    let resumed = host.snapshot(client.scope, id);
    assert!(!resumed.writers().all_paused());
    assert_eq!(resumed.control_version(), before.control_version());
    assert_eq!(resumed.revision().get(), before.revision().get() + 2);
    assert_eq!(
        host.store
            .record(host.history, report(original, Outcome::Applied)),
        Ok(Progress::Applied)
    );
    assert_eq!(host.snapshot(client.scope, id), resumed);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM events WHERE kind IN ('paused','resumed')"
        ),
        2
    );
    host.close();
    assert_eq!(db.reopen().snapshot(client.scope, id), resumed);
}

#[test]
fn two_schedulers_cannot_both_send_and_a_removed_writer_must_still_stop() {
    let (db, host, client, binding) = setup();
    let id = binding.attempt.execution.task;
    let task = host.snapshot(client.scope, id);
    host.service
        .submit(client.pause(2, id, task.control_version()))
        .expect("pause");
    let plan = Proposal::for_binding(&host.snapshot(client.scope, id), binding).expect("proposal");
    let action = start(&host, binding);
    let stale = Err(Failure::Storage(StoreFailure::StalePlan));
    assert_eq!(host.store.begin_control(host.history, plan), stale);
    remove(&host, client, binding);
    host.close();
    let host = db.reopen();
    let lookup = Driver {
        session: host.session,
        answer: |seen, poll: bool| {
            assert!(poll);
            assert_eq!(action, seen);
            report(seen, Outcome::Applied)
        },
    };
    assert_eq!(
        drive(host.store.as_ref(), host.history, binding, &lookup),
        Ok(Progress::Applied)
    );
    let latest = host.snapshot(client.scope, id);
    assert_eq!(latest.desired(), Desired::Removed);
    assert!(latest.writers().all_paused());
    assert_eq!(host.store.begin_control(host.history, plan), stale);
    assert_eq!(start(&host, binding).kind, ActionKind::Stop);
}

#[test]
fn a_failed_observation_event_rolls_back_both_phase_and_action() {
    let (db, host, client, binding) = setup();
    let id = binding.attempt.execution.task;
    let task = host.snapshot(client.scope, id);
    host.service
        .submit(client.pause(2, id, task.control_version()))
        .expect("pause");
    let action = start(&host, binding);
    let before = host.snapshot(client.scope, id);
    let fail = rusqlite::Connection::open(db.path()).expect("injector");
    fail.execute_batch(
        "CREATE TRIGGER skip_paused BEFORE INSERT ON events WHEN NEW.kind='paused'
                        BEGIN SELECT RAISE(IGNORE); END;",
    )
    .expect("fault");
    let answer = report(action, Outcome::Applied);
    assert_eq!(
        host.store.record(host.history, answer.clone()),
        Err(Failure::Storage(StoreFailure::Corrupt))
    );
    assert_eq!(host.snapshot(client.scope, id), before);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM control_actions WHERE state='dispatching'"
        ),
        1
    );
    fail.execute_batch("DROP TRIGGER skip_paused")
        .expect("repair");
    assert_eq!(
        host.store.record(host.history, answer),
        Ok(Progress::Applied)
    );
    assert!(host.snapshot(client.scope, id).writers().all_paused());
}
