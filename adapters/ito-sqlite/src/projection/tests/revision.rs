//! Later intent changes must not rewrite the revision that authorized dispatch.

use super::*;
use ito_domain::{Creation, Revision, TransitionError};
use ito_ports::store::Write;

#[test]
fn upgrading_retired_attempts_recovers_dispatch_revisions_without_events() {
    let db = legacy_fixture();
    let create = create_plan();
    apply_plan(&db, &create, 1).expect("legacy task");
    db.execute_batch(
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch, ordinal, was_uncertain)
         VALUES (5, 2, 1, 1, 6, 7, 1, 1);
         UPDATE outbox SET state='dispatching', last_attempt=2;
         UPDATE outbox SET state='uncertain';
         INSERT INTO evidence (execution_id, attempt, source, source_id, kind, proof)
         VALUES (5, 2, 'projection', 4, 'not_applied', 'complete_inventory');
         UPDATE outbox SET state='ready';
         INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch, ordinal)
         VALUES (5, 8, 1, 1, 6, 7, 2);
         UPDATE outbox SET state='dispatching', last_attempt=8;
         UPDATE tasks SET revision=5, updated_seq=5;",
    )
    .expect("legacy retry");
    upgrade(&db);
    let revisions: (i64, i64) = db
        .query_row(
            "SELECT min(dispatch_revision), max(dispatch_revision) FROM attempts",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("dispatch history");
    assert_eq!(revisions, (2, 5));
    let rebuilt = task(&db, create.next().execution().task)
        .expect("read")
        .expect("stored");
    assert_eq!(rebuilt.revision().get(), 5);
    assert_eq!(rebuilt.last_attempt(), Attempt::new(8));
}

#[test]
fn recorded_dispatch_revision_survives_other_changes_and_detects_tampering() {
    let db = fixture();
    let ready = initial(&db);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(17).expect("sparse attempt"),
    };
    // Model intervening changes before dispatch, independent of retry count.
    db.execute("UPDATE tasks SET revision=7, updated_seq=7", [])
        .expect("revision at dispatch");
    let insert = "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch,
                  ordinal, dispatch_revision, dispatch_control_version)
                  VALUES (5, 17, 1, 1, 6, 7, 1, ?1, 1)";
    for wrong in [None, Some(6), Some(8)] {
        assert!(db.execute(insert, [wrong]).is_err());
    }
    let sent = Task::rebuild_dispatch(
        ready.download(),
        attempt,
        Revision::new(7).expect("revision"),
    )
    .expect("dispatch");
    apply::effects(&db, &ready, &sent, &Write::Dispatch(attempt), 7).expect("record");
    let uncertain = persist(&db, CommitPlan::uncertain(&sent, attempt).expect("unknown"));
    assert_eq!(uncertain.revision().get(), 8);
    assert!(
        db.execute("UPDATE attempts SET dispatch_revision=8", [])
            .is_err()
    );
    db.execute("UPDATE tasks SET revision=9", [])
        .expect("corrupt");
    assert!(matches!(
        task(&db, ready.execution().task),
        Err(StoreError::Corrupt)
    ));
}

#[test]
fn retiring_a_dispatch_after_restore_does_not_authorize_a_retry() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 3);
    let hold = CommitPlan::restore_hold(&sent)
        .expect("freeze")
        .expect("first restore");
    let frozen = persist(&db, hold);
    let unknown = persist(
        &db,
        CommitPlan::uncertain(&frozen, attempt).expect("unknown"),
    );
    let absent = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let ready = persist(
        &db,
        CommitPlan::not_applied(&unknown, absent).expect("retire"),
    );
    assert_eq!(ready.creation(), Creation::Ready);
    assert!(ready.is_frozen());
    let retry = CreateAttempt {
        number: Attempt::new(4).expect("retry"),
        ..attempt
    };
    assert_eq!(
        CommitPlan::dispatch(&ready, retry),
        Err(TransitionError::NotReady)
    );
    let error = db.execute(
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch,
         ordinal, dispatch_revision, dispatch_control_version)
         VALUES (5, 4, 1, 1, 6, 7, 2, ?1, 1)", [ready.revision().get()],
    ).expect_err("cannot bypass the freeze");
    assert!(error.to_string().contains("restored execution"));
    assert!(persist(&db, removed(&ready)).frozen_after_restore());
}

#[test]
fn a_paused_task_cannot_dispatch_or_rewrite_its_pre_dispatch_control_version() {
    use ito_ports::acceptance::{Pause, Resume};

    let db = fixture();
    let ready = initial(&db);
    let id = ready.execution().task;
    let pause = Pause {
        request: RequestId::new(2).expect("pause"),
        task: id,
        expected: ready.control_version(),
    };
    let paused = persist(&db, CommitPlan::pause(&ready, pause).expect("pause"));
    let insert = "INSERT INTO attempts (execution_id,attempt,effect_id,generation,instance_id,instance_epoch,
                  ordinal,dispatch_revision,dispatch_control_version)
                  VALUES (5,1,1,1,6,7,1,?1,?2)";
    // Simulate a pending revision while the latest intent still forbids delivery.
    db.execute_batch("SAVEPOINT paused; UPDATE tasks SET revision=3;")
        .expect("candidate");
    assert!(db.execute(insert, [3, 2]).is_err());
    db.execute_batch("ROLLBACK TO paused; RELEASE paused;")
        .expect("discard");
    let resume = Resume {
        request: RequestId::new(3).expect("resume"),
        task: id,
        expected: paused.control_version(),
    };
    let running = persist(&db, CommitPlan::resume(&paused, resume).expect("resume"));
    db.execute_batch("SAVEPOINT running; UPDATE tasks SET revision=4;")
        .expect("candidate");
    assert!(db.execute(insert, [4, 1]).is_err());
    db.execute_batch("ROLLBACK TO running; RELEASE running;")
        .expect("discard");
    let (sent, _) = dispatch(&db, &running, 1);
    assert!(
        db.execute("UPDATE attempts SET dispatch_control_version=1", [])
            .is_err()
    );
    assert_eq!(task(&db, id).expect("read"), Some(sent));
}
