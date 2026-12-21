//! A lost send-grant reply must never strand a binding or let a different
//! owner take an in-flight action. Fail only at the SQLite commit boundary.

mod wal;

use super::*;
use crate::writer::WriteConnection;
use ito_ports::store::StoreFailure;
use rusqlite::Transaction;

fn available(stop: bool) -> Result<(WriteConnection, Action)> {
    let (db, previous) = issued()?;
    // This fixture needs a send right that never reached a driver. A
    // definitive driver refusal would retire the selection itself.
    (action::GRANT.abandon)(&db, &previous)?;
    if stop {
        remove(&db)?;
    }
    Ok((WriteConnection::new(db)?, previous))
}

fn remove(db: &Connection) -> Result<()> {
    db.execute_batch(
        "UPDATE tasks SET control_version=3,revision=5,updated_seq=5,desired='removed';
         UPDATE event_cursor SET high_water=5,retained_after=5;
         INSERT INTO outbox(execution_id,kind,state,binding_id) VALUES(4,'stop','ready',7);",
    )?;
    Ok(())
}

fn reserve(db: &Connection, previous: Action) -> Result<Action> {
    let proposal = verify_action(db, previous.history, previous.binding)?;
    action::reserve(db, previous.history, proposal)
}

fn lost() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR), None)
}

fn lose_reply(tx: Transaction<'_>) -> rusqlite::Result<()> {
    tx.commit()?;
    Err(lost())
}

#[test]
fn a_lost_commit_acknowledgement_returns_only_the_verified_fresh_send_right() -> Result<()> {
    for stop in [false, true] {
        let (mut writer, previous) = available(stop)?;
        let mut prepared = None;
        let granted = writer.checked_transaction(
            |db| {
                let fresh = reserve(db, previous)?;
                assert_eq!(prepared.replace(fresh), None);
                Ok(fresh)
            },
            lose_reply,
            action::GRANT,
        )?;
        assert_eq!(Some(granted), prepared);
        assert_ne!(granted.id, previous.id);
        assert_eq!(granted.kind == ActionKind::Stop, stop);
        writer.transaction(
            |db| {
                assert_eq!(pending(db, granted)?, Some(Pending::Dispatching));
                assert!(matches!(reserve(db, previous), Err(StoreError::StalePlan)));
                assert_eq!(count(db, "control_actions"), 2);
                assert_eq!(count(db, "events"), 0);
                let report = Report {
                    action: granted,
                    outcome: Outcome::Unknown,
                };
                assert_eq!(
                    reply::apply(db, granted.history, Some(granted), &report)?,
                    Some(Progress::Uncertain)
                );
                assert_eq!(
                    pending(db, granted)?,
                    Some(Pending::Inspect {
                        action: granted,
                        offset: 0
                    })
                );
                Ok(())
            },
            Transaction::commit,
        )?;
    }
    Ok(())
}

#[test]
fn a_rolled_back_send_grant_never_exposes_the_key_sqlite_reuses_for_the_next_owner() -> Result<()> {
    let (mut writer, previous) = available(false)?;
    let mut failed = None;
    let result = writer.checked_transaction(
        |db| {
            let fresh = reserve(db, previous)?;
            failed = Some(fresh);
            Ok(fresh)
        },
        |tx| {
            tx.rollback()?;
            Err(lost())
        },
        action::GRANT,
    );
    assert_eq!(
        result.map_err(StoreFailure::from),
        Err(StoreFailure::OutcomeUnknown)
    );
    let granted = writer.checked_transaction(
        |db| {
            assert_eq!(pending(db, previous)?, None);
            assert_eq!(count(db, "control_actions"), 1);
            reserve(db, previous)
        },
        |tx| tx.commit(),
        action::GRANT,
    )?;
    assert_eq!(Some(granted), failed);
    writer.transaction(
        |db| {
            assert_eq!(pending(db, granted)?, Some(Pending::Dispatching));
            assert_eq!(count(db, "events"), 0);
            Ok(())
        },
        Transaction::commit,
    )
}

#[test]
fn a_still_open_transaction_cannot_prove_its_own_grant() -> Result<()> {
    let (mut writer, previous) = available(false)?;
    let result = writer.checked_transaction(
        |db| reserve(db, previous),
        |mut tx| {
            tx.set_drop_behavior(rusqlite::DropBehavior::Ignore);
            Err(lost())
        },
        action::GRANT,
    );
    assert_eq!(
        result.map_err(StoreFailure::from),
        Err(StoreFailure::OutcomeUnknown)
    );
    writer.transaction(
        |db| {
            assert_eq!(pending(db, previous)?, None);
            assert_eq!(count(db, "control_actions"), 1);
            assert_eq!(count(db, "events"), 0);
            Ok(())
        },
        Transaction::commit,
    )
}

#[test]
fn neither_confirmation_nor_cleanup_can_take_over_another_delivery() -> Result<()> {
    let (db, owner) = issued()?;
    let other_key = SelectionKey {
        selection_version: SelectionVersion::new(2).expect("later selection"),
        ..key(owner)
    };
    let other = Action {
        kind: ActionKind::Select(other_key),
        ..owner
    };
    let other_id = Action {
        id: std::num::NonZeroU64::new(2).expect("other action"),
        ..owner
    };
    for wrong in [other, other_id] {
        assert!(!(action::GRANT.confirm)(&db, &wrong)?);
        (action::GRANT.abandon)(&db, &wrong)?;
        assert_eq!(pending(&db, owner)?, Some(Pending::Dispatching));
    }
    assert_eq!(
        record(&db, Some(owner), owner, selected())?,
        Some(Progress::Applied)
    );
    assert!(!(action::GRANT.confirm)(&db, &owner)?);
    (action::GRANT.abandon)(&db, &owner)?;
    assert_eq!(
        action::lookup(&db, owner)?.expect("real action").state,
        "applied"
    );
    assert_eq!(
        task(&db).selection(),
        Some(SelectionStatus::Confirmed(key(owner)))
    );
    assert_eq!(count(&db, "events"), 1);
    Ok(())
}
