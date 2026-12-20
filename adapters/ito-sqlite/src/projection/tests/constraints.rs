//! Projection writes must preserve binding identity and commit all stop obligations together.

use super::*;

#[test]
fn invalid_combinations_and_stale_versions_never_advance_a_projection() {
    let db = fixture();
    let ready = initial(&db);
    let stale = removed(&ready);
    let (sent, _) = dispatch(&db, &ready, 1);
    for sql in [
        "UPDATE outbox SET state='confirmed' WHERE kind='create'",
        "UPDATE outbox SET state='confirmed',result='rejected' WHERE kind='create'",
        "UPDATE outbox SET state='confirmed',result='rejected',rejection_code=9",
        "UPDATE outbox SET result='applied' WHERE kind='create'",
        "UPDATE outbox SET state='ready', last_attempt=NULL WHERE kind='create'",
        "UPDATE attempts SET instance_epoch=8",
        "INSERT INTO evidence (execution_id, attempt, source, source_id, kind, proof)
         VALUES (5, 1, 'projection', 1, 'not_applied', 'complete_inventory')",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
    assert!(matches!(
        apply_plan(&db, &stale, 3),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(task(&db, sent.execution().task).expect("read"), Some(sent));
}

#[test]
fn a_retired_native_id_can_be_reused_without_losing_the_original_binding() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 1);
    let first = Binding {
        attempt,
        id: BindingId::new(8).expect("first"),
    };
    let bound = persist(&db, CommitPlan::bind(&sent, first).expect("bound"));
    let isolated = persist(&db, conflict(&bound, attempt, 9));
    let reuse = "UPDATE bindings SET native_id='native' WHERE binding_id=9";
    db.execute(
        "UPDATE bindings SET native_id='native' WHERE binding_id=8",
        [],
    )
    .expect("first active native id");
    assert!(db.execute(reuse, []).is_err());
    db.execute("UPDATE bindings SET active=0 WHERE binding_id=8", [])
        .expect("retire");
    db.execute(reuse, []).expect("new lifetime");
    assert_eq!(
        task(&db, sent.execution().task).expect("read"),
        Some(isolated)
    );
}

#[test]
fn reconfirming_a_stop_obligation_does_not_reactivate_a_finished_effect() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 1);
    let binding = Binding {
        attempt,
        id: BindingId::new(8).expect("first"),
    };
    let bound = persist(&db, CommitPlan::bind(&sent, binding).expect("bound"));
    let gone = persist(&db, removed(&bound));
    db.execute_batch(
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch, ordinal)
         SELECT execution_id, 2, effect_id, 1, 6, 7, 1 FROM outbox WHERE kind='stop';
         UPDATE outbox SET state='confirmed', result='applied', last_attempt=2 WHERE kind='stop';"
    ).expect("simulate completed stop");
    persist(&db, conflict(&gone, attempt, 9));
    let mut stops = db
        .prepare("SELECT binding_id, state FROM outbox WHERE kind='stop' ORDER BY binding_id")
        .expect("query");
    let rows = stops
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .expect("stops")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("states");
    assert_eq!(rows, [(8, "confirmed".to_owned()), (9, "ready".to_owned())]);
}

#[test]
fn a_failed_second_stop_leaves_no_partial_removal() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 1);
    let binding = Binding {
        attempt,
        id: BindingId::new(8).expect("first"),
    };
    let bound = persist(&db, CommitPlan::bind(&sent, binding).expect("bound"));
    let isolated = persist(&db, conflict(&bound, attempt, 9));
    db.execute_batch(
        "CREATE TRIGGER abort_stop BEFORE INSERT ON outbox WHEN NEW.kind='stop' AND NEW.binding_id=9
         BEGIN SELECT RAISE(ABORT,'stop fault'); END"
    ).expect("inject fault");
    let tx = db.unchecked_transaction().expect("transaction");
    assert!(apply_plan(&tx, &removed(&isolated), 5).is_err());
    tx.rollback().expect("rollback");
    assert_eq!(
        task(&db, isolated.execution().task).expect("read"),
        Some(isolated)
    );
    let stops: i64 = db
        .query_row("SELECT count(*) FROM outbox WHERE kind='stop'", [], |row| {
            row.get(0)
        })
        .expect("stops");
    assert_eq!(stops, 0);
}
