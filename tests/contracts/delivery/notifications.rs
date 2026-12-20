//! T04. Delivery identity includes execution, generation, session and attempt.

use super::*;
use ito_domain::{Attempt, ExecutionId, Generation, InstanceEpoch, InstanceId};

fn quarantined(db: &Database) -> u64 {
    db.reader()
        .query_row("SELECT count(*) FROM unmatched_creates", [], |row| {
            row.get(0)
        })
        .expect("audit")
}

#[test]
fn old_sessions_wrong_generations_and_gaps_are_isolated_without_modifying_the_projection() {
    let (db, host, client, id) = setup();
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, id), 3);
    let mut keys = [attempt; 6];
    keys[0].execution.id = ExecutionId::new(100).expect("other execution");
    keys[1].execution.generation = Generation::new(2).expect("other generation");
    keys[2].execution.session.instance = InstanceId::new(33).expect("other instance");
    keys[3].execution.session.epoch = InstanceEpoch::new(4).expect("old session");
    keys[4].number = Attempt::new(2).expect("gap");
    keys[5].number = Attempt::new(9).expect("future");
    for key in keys {
        for _ in 0..2 {
            assert_eq!(
                host.delivery(&Offline).observe(writer(key, 9)),
                Err(WorkerError::UnmatchedEvidence)
            );
        }
        assert_eq!(host.snapshot(client.scope, id), sent);
    }
    assert_eq!(quarantined(&db), keys.len() as u64);
    assert_eq!(db.totals().events, 2);
    assert!(
        host.delivery(&Offline)
            .observe(writer(attempt, 9))
            .expect("real key")
    );
    assert!(
        !host
            .delivery(&Offline)
            .observe(CreateEvidence::OutcomeUnknown(attempt))
            .expect("late timeout")
    );
    assert!(
        !host
            .delivery(&Offline)
            .observe(writer(attempt, 9))
            .expect("duplicate binding")
    );
    assert_eq!(db.totals().events, 3);
    host.close();
    assert_eq!(quarantined(&db), keys.len() as u64);
}

#[test]
fn a_foreign_answer_does_not_bind_either_task_or_leave_dispatch_in_flight() {
    let (db, host, client, first) = setup();
    let second = host
        .service
        .submit(client.create(2, 3, 4))
        .expect("second")
        .task;
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, first), 1);
    let wrong = Driver {
        session: host.session,
        answer: |_, _| writer(attempt, 11),
    };
    assert_eq!(
        host.delivery(&wrong).dispatch(second),
        Err(WorkerError::UnmatchedEvidence)
    );
    assert_eq!(host.snapshot(client.scope, first), sent);
    let pending = host
        .delivery(&wrong)
        .pending(second)
        .expect("second unresolved");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].execution.task, second);
    assert_eq!(quarantined(&db), 1);
}

#[test]
fn a_binding_lifetime_owned_by_another_execution_cannot_be_reassigned() {
    let (db, host, client, first) = setup();
    let driver = Driver {
        session: host.session,
        answer: |a, _| writer(a, 111),
    };
    host.delivery(&driver).dispatch(first).expect("first owner");
    let task = host.snapshot(client.scope, first);
    let second = host
        .service
        .submit(client.create(2, 3, 4))
        .expect("second")
        .task;
    assert_eq!(
        host.delivery(&driver).dispatch(second),
        Err(WorkerError::UnmatchedEvidence)
    );
    let pending = host
        .delivery(&driver)
        .pending(second)
        .expect("second unresolved")[0];
    assert_eq!(
        host.delivery(&driver).inventory(pending),
        Err(WorkerError::UnmatchedEvidence)
    );
    assert!(
        host.delivery(&driver)
            .pending(second)
            .expect("deferred bad lookup")
            .is_empty()
    );
    host.store
        .resume_inventory(host.history, pending)
        .expect("ticket returned");
    let unique = Driver {
        session: host.session,
        answer: |a, _| writer(a, 112),
    };
    assert!(
        host.delivery(&unique)
            .inventory(pending)
            .expect("corrected identity")
    );
    assert_eq!(host.snapshot(client.scope, first), task);
    assert_eq!(quarantined(&db), 1);
}
