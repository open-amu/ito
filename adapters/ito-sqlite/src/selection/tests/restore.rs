//! Backup activation invalidates earlier readbacks without discarding the
//! accepted watermark. A restored fallback may need a new confirmation.

use super::*;

fn first_applied(db: &Connection) -> Result<()> {
    db.execute_batch(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         SELECT store_epoch,4,7,'select','applied',8,1 FROM store_meta;",
    )?;
    Ok(())
}

fn replacing() -> Result<Connection> {
    let db = pending()?;
    first_applied(&db)?;
    db.execute_batch(
        "UPDATE selection_heads SET confirmed_version=1,pending_version=NULL,confirmations=1;
         INSERT INTO operations VALUES(3,1,1,'select');
         INSERT INTO selections VALUES(4,8,2,3,1);
         INSERT INTO payloads VALUES(4,x'000000000000000c',x'00000000000000000000000000000005');
         INSERT INTO payload_claims VALUES(4,x'00000000000000000000000000000005');
         INSERT INTO selection_members VALUES(4,2,x'000000000000000c');
         UPDATE selection_heads SET selection_version=2,pending_version=2;
         UPDATE tasks SET control_version=3,revision=6,updated_seq=6;
         UPDATE event_cursor SET high_water=6,retained_after=6;",
    )?;
    validate(&db)?;
    Ok(db)
}

fn new_history(db: &Connection) -> Result<()> {
    db.execute_batch(
        "INSERT INTO store_epochs VALUES(2,1,'restored');
         UPDATE store_meta SET store_epoch=2;",
    )?;
    Ok(())
}

#[test]
fn an_applied_pending_delivery_cannot_be_sent_again_by_a_live_writer() -> Result<()> {
    let db = pending()?;
    first_applied(&db)?;
    assert!(matches!(validate(&db), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_pending_replacement_cannot_keep_a_fallback_from_an_earlier_history() -> Result<()> {
    let db = replacing()?;
    let before = task(&db);
    let (binding, key) = target(&before);
    assert!(before.confirmed_selection().is_some());
    new_history(&db)?;
    assert!(matches!(validate(&db), Err(StoreError::Corrupt)));
    commit::restore_hold(&db, &before)?;
    validate(&db)?;
    let held = task(&db);
    assert_eq!(held.confirmed_selection(), None);
    assert_eq!(held.selection(), Some(SelectionStatus::Pending(key)));
    commit::restore_verified(&db, &held, &[])?;
    commit::selection_unpinned(&db, binding, key)?;
    assert_eq!(task(&db).selection(), None);
    assert_eq!(task(&db).latest_selection(), Some(key));
    validate(&db)?;
    Ok(())
}

#[test]
fn rechecking_an_older_fallback_cannot_recycle_the_latest_rejected_version() -> Result<()> {
    let db = replacing()?;
    let before = task(&db);
    let (binding, rejected) = target(&before);
    let older = before.confirmed_selection().expect("fallback");
    commit::selection_unpinned(&db, binding, rejected)?;
    validate(&db)?;
    assert!(
        db.execute("UPDATE selection_heads SET selection_version=1", [])
            .is_err()
    );
    assert!(
        db.execute("UPDATE selection_heads SET pending_version=2", [])
            .is_err()
    );
    new_history(&db)?;
    commit::restore_hold(&db, &task(&db))?;
    assert_eq!(task(&db).selection(), Some(SelectionStatus::Pending(older)));
    validate(&db)?;
    commit::restore_verified(&db, &task(&db), &[])?;
    let ready = task(&db);
    first_applied(&db)?;
    let (choice, _, _) = super::super::files(&db, binding, older)?;
    let readback = choice
        .confirm(
            choice.manifest(),
            older.selection_version,
            &[true, false, false],
        )
        .expect("old priorities");
    commit::selection_reply(&db, &ready, binding, &readback)?;
    let after = task(&db);
    assert_eq!(after.selection(), Some(SelectionStatus::Confirmed(older)));
    assert_eq!(after.latest_selection(), Some(rejected));
    assert_eq!(after.revision().get(), ready.revision().get() + 1);
    assert_eq!(after.control_version(), ready.control_version());
    validate(&db)?;
    Ok(())
}
