//! Reconstruct rejection history from immutable facts after pruning. A
//! terminal control alone must never retire an unpublished selection grant.

mod restore;

use super::{reject, validate};
use crate::{OpenMode, Result, StoreError, commit, open, projection};
use ito_domain::{Binding, SelectionKey, SelectionStatus, Task, TaskId};
use ito_ports::store::{ProfileId, SelectionRejection, StoreEpoch};
use rusqlite::Connection;

fn pending() -> Result<Connection> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    let tx = db.transaction()?;
    let profile = ProfileId::new(1).expect("profile");
    let epoch = StoreEpoch::new(1).expect("history");
    open::activate(&tx, OpenMode::Create { profile, epoch }, 0)?;
    tx.execute_batch(include_str!(
        "../control/tests/fixtures/pending_selection.sql"
    ))?;
    tx.commit()?;
    validate(&db)?;
    Ok(db)
}

fn task(db: &Connection) -> Task {
    projection::task(db, TaskId::new(1).expect("task"))
        .expect("rebuild")
        .expect("current task")
}

fn target(task: &Task) -> (Binding, SelectionKey) {
    let binding = task.writers().bindings().next().expect("binding");
    let Some(SelectionStatus::Pending(key)) = task.selection() else {
        panic!("pending selection");
    };
    (binding, key)
}

fn not_applied(db: &Connection) -> Result<()> {
    db.execute_batch(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         SELECT store_epoch,4,7,'select','not_applied',8,1 FROM store_meta;",
    )?;
    Ok(())
}

#[test]
fn a_pin_failure_has_no_driver_proof_and_its_immutable_record_survives_event_retention()
-> Result<()> {
    let db = pending()?;
    let before = task(&db);
    let (binding, key) = target(&before);
    assert!(matches!(
        reject(&db, &before, key, SelectionRejection::NotApplied),
        Err(StoreError::Corrupt)
    ));
    assert_eq!(task(&db), before);
    commit::selection_unpinned(&db, binding, key)?;
    assert_eq!(task(&db).selection(), None);
    assert_eq!(task(&db).latest_selection(), Some(key));
    assert!(!db.prepare("SELECT 1 FROM control_actions")?.exists([])?);
    assert!(
        db.prepare(
            "SELECT 1 FROM selection_rejections WHERE reason='pin_failed'
                        AND issued_epoch=1 AND control_id IS NULL"
        )?
        .exists([])?
    );
    assert!(
        db.execute("UPDATE selection_rejections SET issued_epoch=1", [])
            .is_err()
    );
    assert!(db.execute("DELETE FROM selection_rejections", []).is_err());
    db.execute_batch("UPDATE event_cursor SET retained_after=high_water; DELETE FROM events;")?;
    validate(&db)?;
    // Model a damaged archive without changing the head or task revision.
    db.execute_batch(
        "DROP TRIGGER protect_selection_rejections_delete; DELETE FROM selection_rejections;",
    )?;
    assert!(matches!(validate(&db), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_non_send_cannot_stand_in_for_the_later_action_that_rejected_the_selection() -> Result<()> {
    let db = pending()?;
    let before = task(&db);
    let (binding, key) = target(&before);
    db.execute_batch(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         SELECT store_epoch,4,7,'select','unpublished',8,1 FROM store_meta;",
    )?;
    validate(&db)?;
    assert_eq!(task(&db), before);
    not_applied(&db)?;
    commit::selection_not_applied(&db, &before, binding, key, SelectionRejection::NotApplied)?;
    assert!(
        db.prepare(
            "SELECT 1 FROM selection_rejections WHERE reason='not_applied'
                        AND issued_epoch=1 AND control_id=2"
        )?
        .exists([])?
    );
    validate(&db)?;
    db.execute_batch(
        "DROP TRIGGER protect_selection_rejections_update;
                      UPDATE selection_rejections SET control_id=1;",
    )?;
    assert!(matches!(validate(&db), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_different_history_or_a_later_success_cannot_prove_a_driver_refusal() -> Result<()> {
    let db = pending()?;
    let before = task(&db);
    let (binding, key) = target(&before);
    not_applied(&db)?;
    db.execute_batch(
        "INSERT INTO store_epochs VALUES(2,1,'restored');
                      UPDATE store_meta SET store_epoch=2;",
    )?;
    assert!(matches!(
        reject(&db, &before, key, SelectionRejection::NotApplied),
        Err(StoreError::Corrupt)
    ));
    not_applied(&db)?;
    commit::selection_not_applied(&db, &before, binding, key, SelectionRejection::NotApplied)?;
    validate(&db)?;
    db.execute_batch(
        "DROP TRIGGER protect_selection_rejections_update;
                      UPDATE selection_rejections SET issued_epoch=1;",
    )?;
    assert!(matches!(validate(&db), Err(StoreError::Corrupt)));
    db.execute_batch(
        "UPDATE selection_rejections SET issued_epoch=2;
                      UPDATE control_actions SET state='applied' WHERE control_id=2;",
    )?;
    assert!(matches!(validate(&db), Err(StoreError::Corrupt)));
    Ok(())
}
