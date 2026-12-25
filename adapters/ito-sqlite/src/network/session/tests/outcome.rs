//! Lost commits are resolved from the two slots. A half-written pair or
//! an unpublishable confirmation must roll back as a unit.

use super::*;
use crate::{Result, StoreError, network::session, open::writer, writer::WriteConnection};
use ito_ports::store::StoreFailure;

fn lose_reply(path: &Path, plan: &SessionPlan) -> Result<()> {
    let mut db = WriteConnection::new(writer(path, existing(original()))?)?;
    let result = db.transaction(
        |db| session::commit(db, original(), plan),
        |tx| {
            tx.commit()?;
            Err(rusqlite::Error::InvalidQuery)
        },
    );
    assert_eq!(
        result.map_err(StoreFailure::from),
        Err(StoreFailure::OutcomeUnknown)
    );
    Ok(())
}

#[test]
fn unknown_issue_and_confirmation_cannot_be_sent_twice_after_reopen() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = open(&path);
    let binding = bind(&store, 1);
    let plan = issue(&store, binding, SourcePrivacy::Public);
    let first = &plan.next().action;
    store.close()?;

    lose_reply(&path, &plan)?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(store.commit_session(&plan), Err(StoreFailure::StalePlan));
    let snapshot = store
        .session_snapshot(original(), binding)
        .expect("read durable state");
    assert_eq!(snapshot.status.latest.as_ref(), Some(plan.next()));
    assert_eq!(snapshot.status.published, None);
    assert_eq!(
        SessionPlan::issue(
            original(),
            &snapshot.policy,
            &snapshot.facts,
            binding,
            first.context,
            &snapshot.status
        ),
        Ok(None)
    );
    let reply = confirm(&store, first);
    store.close()?;

    lose_reply(&path, &reply)?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(store.commit_session(&reply), Err(StoreFailure::StalePlan));
    let published = status(&store, binding);
    assert_eq!(published.last_issued, Some(first.sequence));
    assert_eq!(published.published, published.last_issued);
    assert_eq!(published.latest.expect("assignment").action, *first);
    assert!(!published.settled);
    store
        .commit_session(&confirm(&store, first))
        .expect("reinspect");
    let grant = activation(&store, first);
    store.close()?;
    lose_reply(&path, &grant)?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(store.commit_session(&grant), Err(StoreFailure::StalePlan));
    let pending = status(&store, binding);
    assert_eq!(pending.published, Some(first.sequence));
    assert_eq!(pending.latest.as_ref(), Some(grant.next()));
    assert_eq!(pending.published_settings(), NetworkSettings::CLOSED);
    let action = &grant.next().action;
    store
        .commit_session(&confirm(&store, action))
        .expect("inspect activation");
    assert_eq!(
        status(&store, binding).published_settings(),
        action.settings()
    );
    Ok(())
}

fn interrupt(path: &Path, plan: &SessionPlan, point: &str) -> Result<()> {
    let mut db = WriteConnection::new(writer(path, existing(original()))?)?;
    let result = db.transaction(
        |db| {
            db.execute_batch(&format!(
                "CREATE TEMP TRIGGER interrupt_session {point}
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;"
            ))?;
            session::commit(db, original(), plan)
        },
        rusqlite::Transaction::commit,
    );
    assert!(matches!(result, Err(StoreError::Database(_))), "{result:?}");
    Ok(())
}

#[test]
fn neither_origin_nor_confirmation_survives_a_failed_second_write() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = open(&path);
    let binding = bind(&store, 1);
    let before = status(&store, binding);
    let plan = issue(&store, binding, SourcePrivacy::Private);
    store.close()?;

    interrupt(
        &path,
        &plan,
        "BEFORE INSERT ON network_sessions WHEN NEW.slot='latest'",
    )?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(status(&store, binding), before);
    assert_eq!(store.network_origin(original(), binding), Ok(None));
    store.commit_session(&plan).expect("retry issue");
    let pending = status(&store, binding);
    let reply = confirm(&store, &plan.next().action);
    store.close()?;

    interrupt(&path, &reply, "BEFORE UPDATE ON network_publication")?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(status(&store, binding), pending);
    store.commit_session(&reply).expect("retry confirmation");
    assert_eq!(status(&store, binding).published, pending.last_issued);
    Ok(())
}

#[test]
fn a_changed_output_claim_or_recovery_barrier_fences_issuance_and_readback() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = open(&path);
    let binding = bind(&store, 1);
    let plan = issue(&store, binding, SourcePrivacy::Public);
    store.close()?;
    let save = |plan: &SessionPlan| -> Result<()> {
        let mut db = WriteConnection::new(writer(&path, existing(original()))?)?;
        for change in [
            "DELETE FROM claims",
            "UPDATE recovery_barrier SET verified=0",
        ] {
            let result = db.transaction(
                |db| {
                    assert_eq!(db.execute(change, [])?, 1);
                    session::commit(db, original(), plan)
                },
                rusqlite::Transaction::commit,
            );
            assert!(
                matches!(result, Err(StoreError::StalePlan)),
                "{change}: {result:?}"
            );
        }
        db.transaction(
            |db| session::commit(db, original(), plan),
            rusqlite::Transaction::commit,
        )
    };
    save(&plan)?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let confirmation = confirm(&store, &plan.next().action);
    store.close()?;
    save(&confirmation)
}
