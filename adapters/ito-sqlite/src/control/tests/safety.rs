//! A late priority report can retire a delivery without conferring fresh
//! authority over files. A historical key cannot be rewritten in place.

use super::*;

#[test]
fn removal_before_readback_consumes_the_reply_but_never_confirms_the_selection() -> Result<()> {
    let (db, action) = issued()?;
    db.execute_batch(
        "UPDATE tasks SET control_version=3,revision=5,updated_seq=5,desired='removed';
         UPDATE event_cursor SET high_water=5,retained_after=5;
         INSERT INTO outbox(execution_id,kind,state,binding_id) VALUES(4,'stop','ready',7);",
    )?;
    let before = task(&db);
    assert_eq!(
        before.selection(),
        Some(SelectionStatus::Pending(key(action)))
    );
    assert_eq!(
        record(&db, None, action, selected())?,
        Some(Progress::Applied)
    );
    assert_eq!(pending(&db, action)?, None);
    assert_eq!(task(&db), before);
    assert_eq!(count(&db, "events"), 0);
    assert_eq!(count(&db, "payload_claims"), 1);
    let next = verify_action(&db, action.history, action.binding)?;
    assert_eq!(next.kind(), ActionKind::Stop);
    Ok(())
}

#[test]
fn a_superseded_inspection_cannot_confirm_the_same_key_in_the_new_history() -> Result<()> {
    let (db, action) = issued()?;
    let before = task(&db);
    recover(&db)?;
    db.execute_batch(
        "INSERT INTO store_epochs VALUES(2,1,'restored');
         UPDATE control_actions SET superseded_epoch=2 WHERE kind='select';",
    )?;
    let history = History {
        epoch: StoreEpoch::new(2).expect("new history"),
        ..action.history
    };
    let report = Report {
        action,
        outcome: selected(),
    };
    assert_eq!(
        reply::apply(&db, history, Some(action), &report)?,
        Some(Progress::Idle)
    );
    assert_eq!(reply::apply(&db, history, None, &report)?, None);
    assert_eq!(count(&db, "unmatched_controls"), 1);
    assert_eq!(action::pending(&db, history, action.binding)?, None);
    assert_eq!(task(&db), before);
    assert_eq!(count(&db, "events"), 0);
    Ok(())
}

#[test]
fn a_missing_substituted_or_mutated_selection_key_never_reaches_the_control_queue() -> Result<()> {
    let (db, action) = issued()?;
    // A completed action frees the pending slot. The key constraints must
    // still reject every malformed insertion individually.
    (action::GRANT.abandon)(&db, &action)?;
    for row in [
        "'select',NULL,NULL",
        "'select',8,NULL",
        "'select',NULL,1",
        "'select',9,1",
        "'select',8,2",
        "'pause',8,1",
        "'resume',8,NULL",
    ] {
        let invalid = format!(
            "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,state,kind,manifest_id,selection_version)
             VALUES(1,4,7,'dispatching',{row})"
        );
        assert!(db.execute(&invalid, []).is_err(), "{row}");
    }
    assert!(
        db.execute(
            "UPDATE control_actions SET kind='pause',manifest_id=NULL,selection_version=NULL",
            [],
        )
        .is_err()
    );
    assert_eq!(count(&db, "control_actions"), 1);
    assert_eq!(count(&db, "events"), 0);
    assert_eq!(pending(&db, action)?, None);
    assert!(action::lookup(&db, action)?.is_some());
    Ok(())
}

#[test]
fn an_unpublished_grant_cannot_prove_a_refusal_even_inside_the_commit_boundary() -> Result<()> {
    let (db, action) = issued()?;
    let before = task(&db);
    (action::GRANT.abandon)(&db, &action)?;
    let tx = db.unchecked_transaction()?;
    assert!(matches!(
        crate::commit::selection_not_applied(
            &tx,
            &before,
            action.binding,
            key(action),
            ito_ports::store::SelectionRejection::NotApplied
        ),
        Err(StoreError::Corrupt)
    ));
    tx.rollback()?;
    assert_eq!(record(&db, None, action, Outcome::NotApplied)?, None);
    assert_eq!(task(&db), before);
    assert_eq!(count(&db, "selection_rejections"), 0);
    assert_eq!(count(&db, "events"), 0);
    crate::commit::selection_unpinned(&db, action.binding, key(action))?;
    assert_eq!(task(&db).selection(), None);
    crate::selection::validate(&db)?;
    Ok(())
}

#[test]
fn preflight_rejects_confirmations_from_an_earlier_store_history() -> Result<()> {
    let (db, action) = issued()?;
    record(&db, None, action, selected())?;
    crate::selection::validate(&db)?;
    // Simulate omitting the hold when activating a backup. The task and
    // counters still agree, but the old observation lost its authority.
    db.execute_batch(
        "INSERT INTO store_epochs VALUES(2,1,'restored');
                      UPDATE store_meta SET store_epoch=2;",
    )?;
    assert!(matches!(
        crate::selection::validate(&db),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
