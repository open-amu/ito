//! A replacement stop and the retirement of the old key must commit as
//! one grant, even after a rollback or lost commit acknowledgement.

use super::*;
use crate::selection;

fn removed() -> Result<(Connection, Action)> {
    let (db, action) = issued()?;
    db.execute_batch(
        "UPDATE tasks SET control_version=3,revision=5,updated_seq=5,desired='removed';
         UPDATE event_cursor SET high_water=5,retained_after=5;
         INSERT INTO outbox(execution_id,kind,state,binding_id) VALUES(4,'stop','ready',7);",
    )?;
    Ok((db, action))
}

#[test]
fn neither_a_live_sender_nor_an_inherited_selection_can_be_interrupted() -> Result<()> {
    let (db, prior) = removed()?;
    let verify = || verify_action(&db, prior.history, prior.binding);
    assert!(matches!(verify(), Err(StoreError::StalePlan)));
    let invalid = "UPDATE control_actions SET state='interrupted'";
    assert!(db.execute(invalid, []).is_err());
    recover(&db)?;
    assert_eq!(verify()?.interrupted_selection(), Some(prior));
    // A state change without a reserved stop must fail inside SQLite too.
    assert!(db.execute(invalid, []).is_err());
    db.execute_batch("UPDATE recovery_barrier SET verified=0")?;
    assert!(matches!(verify(), Err(StoreError::StalePlan)));
    // Even a prematurely opened barrier cannot lend the new host the
    // right to interrupt an unresolved delivery from the old history.
    db.execute_batch(
        "INSERT INTO store_epochs VALUES(2,1,'restored');
         UPDATE store_meta SET store_epoch=2;
         UPDATE recovery_barrier SET store_epoch=2,verified=1;",
    )?;
    let current = History {
        epoch: StoreEpoch::new(2).expect("restored history"),
        ..prior.history
    };
    assert!(matches!(
        verify_action(&db, current, prior.binding),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(
        action::pending(&db, current, prior.binding)?,
        Some(Pending::Inspect {
            action: prior,
            offset: 0
        })
    );
    assert_eq!(count(&db, "control_actions"), 1);
    assert_eq!(count(&db, "payload_claims"), 1);
    Ok(())
}

#[test]
fn a_failed_stop_insertion_keeps_the_old_action_queryable_and_the_outbox_ready() -> Result<()> {
    let (db, prior) = removed()?;
    recover(&db)?;
    let before = task(&db);
    let proposal = verify_action(&db, prior.history, prior.binding)?;
    db.execute_batch(
        "CREATE TRIGGER fail_stop BEFORE INSERT ON control_actions
         WHEN NEW.kind='stop' BEGIN SELECT RAISE(ABORT,'stop fault'); END;",
    )?;
    let tx = db.unchecked_transaction()?;
    assert!(matches!(
        action::reserve(&tx, prior.history, proposal),
        Err(StoreError::Database(_))
    ));
    tx.rollback()?;
    assert_eq!(
        pending(&db, prior)?,
        Some(Pending::Inspect {
            action: prior,
            offset: 0
        })
    );
    assert_eq!(verify_action(&db, prior.history, prior.binding)?, proposal);
    assert_eq!(count(&db, "attempts"), 1);
    assert_eq!(task(&db), before);
    db.execute_batch("DROP TRIGGER fail_stop")?;
    let tx = db.unchecked_transaction()?;
    let stop = action::reserve(&tx, prior.history, proposal)?;
    tx.commit()?;
    assert_eq!(stop.kind, ActionKind::Stop);
    assert_eq!(pending(&db, prior)?, Some(Pending::Dispatching));
    assert_eq!(count(&db, "attempts"), 2);
    assert_eq!(count(&db, "events"), 0);
    assert_eq!(task(&db), before);
    selection::validate(&db)?;
    Ok(())
}

#[test]
fn an_unpublished_stop_keeps_the_selection_retired_and_requires_a_fresh_stop() -> Result<()> {
    let (db, prior) = removed()?;
    recover(&db)?;
    let proposal = verify_action(&db, prior.history, prior.binding)?;
    let tx = db.unchecked_transaction()?;
    let stop = action::reserve(&tx, prior.history, proposal)?;
    tx.commit()?;
    (action::GRANT.abandon)(&db, &stop)?;
    assert_eq!(pending(&db, prior)?, None);
    let next = verify_action(&db, prior.history, prior.binding)?;
    assert_ne!(next, proposal);
    assert_eq!(next.interrupted_selection(), None);
    assert_eq!(next.kind(), ActionKind::Stop);
    assert_eq!(
        record(&db, Some(prior), prior, selected())?,
        Some(Progress::Idle)
    );
    assert_eq!(count(&db, "payload_claims"), 1);
    selection::validate(&db)?;
    assert!(
        db.execute(
            "UPDATE control_actions SET state='uncertain' WHERE kind='select'",
            []
        )
        .is_err()
    );
    // Losing the stop would leave no justification for retiring the key.
    db.execute("DELETE FROM control_actions WHERE kind='stop'", [])?;
    assert!(matches!(selection::validate(&db), Err(StoreError::Corrupt)));
    Ok(())
}
