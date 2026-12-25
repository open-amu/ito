//! A host edit is atomic, compares all fields and cannot move the task stream.

use super::{FixedClock, configure, create, existing, first, original, settings};
use crate::{Result, SqliteStore, StoreError, network, open, writer::WriteConnection};
use ito_domain::{NetworkConditions, NetworkPolicy, NetworkSettings};
use ito_ports::{
    network::{NetworkPlan, NetworkStore},
    store::StoreFailure,
};
use std::{sync::Barrier, thread};

#[test]
fn concurrent_changes_have_one_winner_and_exact_predecessors_are_required() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = SqliteStore::open(&dir.path().join("profile.db"), create(), FixedClock)?;
    let history = original();
    let a = first(history);
    let b = configure(
        history,
        &NetworkPolicy::initial(),
        settings(),
        NetworkConditions {
            metered: true,
            ..Default::default()
        },
    );
    let start = Barrier::new(2);
    let race = |plan: &NetworkPlan| {
        start.wait();
        store.commit_network(plan)
    };
    let (left, right) = thread::scope(|threads| {
        let worker = threads.spawn(|| race(&a));
        let right = race(&b);
        (worker.join().expect("other edit"), right)
    });
    let (winner, loser) = match (left, right) {
        (Ok(()), Err(StoreFailure::StalePlan)) => (&a, &b),
        (Err(StoreFailure::StalePlan), Ok(())) => (&b, &a),
        outcome => panic!("expected one successful edit, got {outcome:?}"),
    };
    let stale = configure(
        history,
        loser.next(),
        NetworkSettings::CLOSED,
        NetworkConditions::default(),
    );
    assert_eq!(
        winner.next().network_version(),
        loser.next().network_version()
    );
    assert_eq!(store.commit_network(&stale), Err(StoreFailure::StalePlan));
    assert_eq!(store.network_policy(history), Ok(winner.next().clone()));
    Ok(())
}

#[test]
fn a_lost_commit_reply_is_resolved_by_readback_and_never_advances_twice() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let history = original();
    let edit = first(history);
    let mut db = WriteConnection::new(open::writer(&path, create())?)?;
    let result = db.transaction(
        |db| network::commit(db, history, &edit),
        |tx| {
            tx.commit()?;
            Err(rusqlite::Error::InvalidQuery)
        },
    );
    assert_eq!(
        result.map_err(StoreFailure::from),
        Err(StoreFailure::OutcomeUnknown)
    );
    drop(db);
    let reopened = SqliteStore::open(&path, existing(history), FixedClock)?;
    assert_eq!(reopened.commit_network(&edit), Err(StoreFailure::StalePlan));
    assert_eq!(reopened.network_policy(history), Ok(edit.next().clone()));
    Ok(())
}

#[test]
fn an_unexpected_successful_secondary_update_rolls_back_the_entire_edit() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let history = original();
    let mut db = WriteConnection::new(open::writer(&path, create())?)?;
    let edit = first(history);
    let failed = db.transaction(
        |db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER drift AFTER UPDATE ON network_policy WHEN NEW.network_version=2
                 BEGIN UPDATE network_policy SET network_version=3, paused=1; END;",
            )?;
            network::commit(db, history, &edit)
        },
        rusqlite::Transaction::commit,
    );
    assert!(matches!(failed, Err(StoreError::Corrupt)));
    db.transaction(
        |db| {
            assert_eq!(network::record::load(db)?, NetworkPolicy::initial());
            network::commit(db, history, &edit)
        },
        rusqlite::Transaction::commit,
    )
}
