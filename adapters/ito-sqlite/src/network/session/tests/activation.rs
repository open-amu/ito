//! Widening needs a fresh send after the complete profile confirms the
//! restricted stage. A full settings echo cannot stand in for that stage.

use super::*;
use crate::{
    Result, StoreError,
    network::{
        self,
        tests::validation::{inject, rejected},
    },
    open::writer,
};
use ito_ports::{network::NetworkStage, store::StoreFailure};

#[test]
fn a_full_readback_cannot_confirm_the_first_assignment_while_a_peer_is_unprepared() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("unprepared.db"));
    let first = bind(&store, 1);
    bind(&store, 2);
    let action = send(&store, first, SourcePrivacy::Public);
    let before = status(&store, first);
    let observed = NetworkReadback {
        action: action.clone(),
        actual: action.effective().settings(),
        dht_authorized: true,
        listening: false,
        port_mapping: false,
        connections: NetworkConnections::default(),
    };
    assert!(
        SessionPlan::confirm(
            store.history,
            &action.policy,
            &facts(&store, first),
            &before,
            &observed,
        )
        .is_err()
    );
    assert_eq!(status(&store, first), before);
    Ok(())
}

#[test]
fn a_new_participant_revokes_an_uncommitted_activation_even_without_a_new_sequence() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("activation.db"));
    let a = bind(&store, 1);
    let first = send(&store, a, SourcePrivacy::Public);
    assert_eq!(first.stage, NetworkStage::Prepare(NetworkSettings::CLOSED));
    store
        .commit_session(&confirm(&store, &first))
        .expect("first confirmation");
    let stale = activation(&store, &first);
    let b = bind(&store, 2);
    assert_eq!(status(&store, a).last_issued, Some(first.sequence));
    assert_eq!(store.commit_session(&stale), Err(StoreFailure::StalePlan));
    assert!(
        SessionPlan::activate(&facts(&store, a), &status(&store, a), &observed(&first)).is_err()
    );

    let other = send(&store, b, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &other))
        .expect("second confirmation");
    let active = activate(&store, &first);
    assert_eq!(active.stage, NetworkStage::Activate(first.sequence));
    assert_eq!(active.sequence.get(), other.sequence.get() + 1);
    assert_eq!(active.settings(), first.effective().settings());
    assert_eq!(store.network_origin(original(), a), Ok(Some(first)));
    assert_eq!(
        status(&store, b).published_settings(),
        NetworkSettings::CLOSED
    );
    Ok(())
}

#[test]
fn a_new_target_supersedes_even_an_unanswered_activation_with_a_preparation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("supersede.db"));
    let a = bind(&store, 1);
    let first = send(&store, a, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &first))
        .expect("prepared");
    let proposal = activation(&store, &first);
    store.commit_session(&proposal).expect("issued");
    let reply = confirm(&store, &proposal.next().action);
    configure(&store, 8);
    let replacement = send(&store, a, SourcePrivacy::Public);
    assert_eq!(
        replacement.stage,
        NetworkStage::Prepare(NetworkSettings::CLOSED)
    );
    assert_eq!(store.commit_session(&reply), Err(StoreFailure::StalePlan));
    store
        .commit_session(&confirm(&store, &replacement))
        .expect("new target");
    let active = activate(&store, &replacement);
    assert_eq!(active.stage, NetworkStage::Activate(replacement.sequence));
    assert_eq!(active.settings().limits().expect("open").connections(), 8);
    Ok(())
}

#[test]
fn sql_uses_the_current_frontier_and_the_exact_preparation_for_activation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("guard.db");
    let store = open(&path);
    let a = bind(&store, 1);
    let b = bind(&store, 2);
    let first = send(&store, a, SourcePrivacy::Public);
    let other = send(&store, b, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &first))
        .expect("first");
    store.close()?;
    let db = writer(&path, existing(original()))?;
    let update = |extra: &str| {
        format!(
            "UPDATE network_sessions SET phase='pending',sequence=3,
        stage='activate',prepared_sequence=1,session_mask=capabilities,
        session_connections=connection_limit,session_download=download_limit,
        session_upload=upload_limit {extra} WHERE binding_id=1 AND slot='latest'"
        )
    };
    rejected(&db, &update(""));
    drop(db);
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    store
        .commit_session(&confirm(&store, &first))
        .expect("reinspect first");
    store
        .commit_session(&confirm(&store, &other))
        .expect("second");
    store.close()?;
    let db = writer(&path, existing(original()))?;
    for damage in [
        ",prepared_sequence=2",
        ",privacy='declared'",
        ",driver_mask=1",
        ",explicit_peers=0",
        ",control_version=control_version+1",
        ",download_limit=download_limit+1",
    ] {
        rejected(&db, &update(damage));
    }
    db.execute_batch("SAVEPOINT valid")?;
    assert_eq!(db.execute(&update(""), [])?, 1);
    network::validate(&db)?;
    inject(
        &db,
        "advance_network_session",
        "UPDATE network_sessions SET prepared_sequence=2 WHERE stage='activate'",
    )?;
    assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
    db.execute_batch("ROLLBACK TO valid; RELEASE valid")?;
    network::validate(&db)
}
