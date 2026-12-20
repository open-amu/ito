//! SQLite's RAISE(IGNORE) can turn a mandatory insert into a successful no-op.

use super::*;

fn ignore(db: &Connection, statement: &str) {
    db.execute_batch(&format!(
        "CREATE TEMP TRIGGER skipped_row BEFORE {statement} BEGIN SELECT RAISE(IGNORE); END"
    ))
    .expect("inject skipped row");
}

fn rejects_missing_row(db: &Connection, plan: &CommitPlan) {
    let id = plan.next().execution().task;
    let tx = db.unchecked_transaction().expect("transaction");
    let result = apply_plan(
        &tx,
        plan,
        number(plan.next().revision().get()).expect("sequence"),
    );
    assert!(matches!(result, Err(StoreError::Corrupt)), "{result:?}");
    tx.rollback().expect("rollback");
    assert_eq!(task(db, id).expect("read").as_ref(), plan.expected());
}

#[test]
fn every_initial_record_is_mandatory() {
    for table in ["tasks", "executions", "claims", "outbox"] {
        let db = fixture();
        ignore(&db, &format!("INSERT ON {table}"));
        rejects_missing_row(&db, &create_plan());
    }
}

#[test]
fn skipping_a_stop_cannot_be_mistaken_for_deduplication() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 1);
    let binding = Binding {
        attempt,
        id: BindingId::new(8).expect("writer"),
    };
    let bound = persist(&db, CommitPlan::bind(&sent, binding).expect("bound"));
    ignore(&db, "INSERT ON outbox WHEN NEW.kind='stop'");
    rejects_missing_row(&db, &removed(&bound));
}

#[test]
fn a_skipped_fact_or_lookup_cannot_leave_a_new_projection() {
    for table in ["bindings", "evidence", "inventories", "quarantines"] {
        let db = fixture();
        let (sent, attempt) = dispatch(&db, &initial(&db), 1);
        let binding = Binding {
            attempt,
            id: BindingId::new(8).expect("writer"),
        };
        let bound = persist(&db, CommitPlan::bind(&sent, binding).expect("bound"));
        ignore(&db, &format!("INSERT ON {table}"));
        rejects_missing_row(&db, &conflict(&bound, attempt, 9));
    }
}

#[test]
fn pausing_an_inventory_requires_recording_the_result() {
    let db = fixture();
    let (sent, attempt) = dispatch(&db, &initial(&db), 1);
    persist(
        &db,
        CommitPlan::uncertain(&sent, attempt).expect("uncertain"),
    );
    let ticket = take(&db, attempt);
    ignore(&db, "INSERT ON evidence");
    let tx = db.unchecked_transaction().expect("transaction");
    assert!(matches!(
        suspend_inventory(&tx, ticket, 1),
        Err(StoreError::Corrupt)
    ));
    tx.rollback().expect("rollback");
    db.execute_batch("DROP TRIGGER skipped_row")
        .expect("remove fault");
    suspend_inventory(&db, ticket, 1).expect("same ticket still valid");
}
