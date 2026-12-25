//! Unchanged control versions do not imply that another participant
//! still owns an unpaused writer. An old readback cannot override a loss.

use super::*;
use crate::{
    Result,
    network::{session::frontier, tests::validation::rejected},
    open::writer,
};
use ito_domain::{CreateOutcome, RejectionCode};
use ito_ports::{
    network::{NetworkPhase, NetworkStage},
    store::StoreFailure,
};

fn prepare_pair(store: &SqliteStore) -> (NetworkAction, NetworkAction) {
    let a = bind(store, 1);
    let b = bind(store, 2);
    let first = send(store, a, SourcePrivacy::Public);
    let second = send(store, b, SourcePrivacy::Public);
    for action in [&first, &second] {
        store
            .commit_session(&confirm(store, action))
            .expect("confirmed");
    }
    (first, second)
}

#[test]
fn a_quarantine_blocks_the_peer_even_if_the_prepared_range_was_empty() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("conflict.db");
    let store = open(&path);
    let (first, other) = prepare_pair(&store);
    let stale = activation(&store, &other);
    let a = first.binding;
    let b = other.binding;
    let quarantine = CommitPlan::compare_create_outcome(
        &facts(&store, a).task,
        a.attempt,
        CreateOutcome::Rejected(RejectionCode::new(8).expect("reason")),
    )
    .expect("same lifetime")
    .expect("contradiction");
    store
        .commit_transition(original(), quarantine)
        .expect("quarantine");
    assert_eq!(
        facts(&store, a).task.control_version(),
        first.control_version
    );
    assert_eq!(first.settings(), NetworkSettings::CLOSED);
    let blocked = status(&store, b);
    assert!(!blocked.settled);
    assert_eq!(blocked.other_bindings, OtherBindings::Waiting);
    assert_eq!(status(&store, a).other_bindings, OtherBindings::Confirmed);
    assert_eq!(store.commit_session(&stale), Err(StoreFailure::StalePlan));

    let withdraw = SessionPlan::issue(
        original(),
        &first.policy,
        &facts(&store, a),
        a,
        NetworkContext {
            output_authorized: false,
            ..first.context
        },
        &status(&store, a),
    )
    .expect("withdrawal")
    .expect("changed target");
    store.commit_session(&withdraw).expect("reserve withdrawal");
    assert!(!status(&store, b).settled);
    store
        .commit_session(&confirm(&store, &withdraw.next().action))
        .expect("closed");
    assert_eq!(status(&store, b).other_bindings, OtherBindings::Confirmed);
    activate(&store, &other);
    Ok(())
}

#[test]
fn pause_freeze_claim_and_create_identity_are_checked_for_every_participant() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("participants.db");
    let store = open(&path);
    let (first, other) = prepare_pair(&store);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    for change in [
        "UPDATE bindings SET paused=1 WHERE binding_id=1",
        "UPDATE tasks SET frozen_after_restore=1 WHERE task_id=(SELECT min(task_id) FROM tasks)",
        "DELETE FROM claims WHERE output_id=1",
        "UPDATE outbox SET state='uncertain',result=NULL,binding_id=NULL WHERE binding_id=1",
    ] {
        db.execute_batch("SAVEPOINT loss")?;
        assert_eq!(db.execute(change, [])?, 1);
        let blocked = frontier::load(&db, original(), other.binding)?;
        assert!(!blocked.settled, "{change}");
        assert_eq!(blocked.other_bindings, OtherBindings::Waiting, "{change}");
        assert_eq!(
            frontier::load(&db, original(), first.binding)?.other_bindings,
            OtherBindings::Confirmed,
            "{change}"
        );
        db.execute_batch("ROLLBACK TO loss; RELEASE loss")?;
    }
    assert!(frontier::load(&db, original(), other.binding)?.settled);
    Ok(())
}

#[test]
fn losing_a_recovery_proof_requires_fresh_physical_observations_even_after_a_survey() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("recovery.db");
    let store = open(&path);
    let (first, other) = prepare_pair(&store);
    let active = activate(&store, &first);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    db.execute("UPDATE recovery_barrier SET verified=0", [])?;
    db.execute("UPDATE recovery_barrier SET verified=1", [])?;
    for action in [active, other] {
        let blocked = frontier::load(&db, original(), action.binding)?;
        assert!(!blocked.settled);
        let record = blocked.latest.expect("old send");
        assert_eq!(record.phase, NetworkPhase::Unverified);
        assert_eq!(record.action, action);
        assert_eq!(record.overlap, NetworkSettings::CLOSED);
    }
    Ok(())
}

#[test]
fn newly_permitted_explicit_peers_require_closed_preparation_and_fresh_publication() -> Result<()> {
    for privacy in [SourcePrivacy::DeclaredPublic, SourcePrivacy::Public] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("explicit.db");
        let store = open(&path);
        let a = bind(&store, 1);
        let first = send(&store, a, SourcePrivacy::Unknown);
        store
            .commit_session(&confirm(&store, &first))
            .expect("prepared");
        let active = activate(&store, &first);
        assert_ne!(active.settings(), NetworkSettings::CLOSED);
        let plan = issue(&store, a, privacy);
        assert_eq!(
            plan.next().action.stage,
            NetworkStage::Prepare(NetworkSettings::CLOSED)
        );
        store.close()?;
        let db = writer(&path, existing(original()))?;
        let privacy = crate::network::session::codec::privacy(privacy);
        rejected(
            &db,
            &format!(
            "UPDATE network_sessions SET stage='prepare',prepared_sequence=NULL,phase='pending',
                sequence=3,privacy='{privacy}',explicit_peers=1,overlap_mask=session_mask,
                overlap_connections=session_connections,overlap_download=session_download,
                overlap_upload=session_upload WHERE slot='latest'"
        ),
        );
    }
    Ok(())
}

#[test]
fn restart_with_an_older_policy_loses_confirmation_without_forgetting_the_action() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("old.db");
    let store = open(&path);
    let (first, other) = prepare_pair(&store);
    let active = activate(&store, &first);
    configure(&store, 8);
    store.close()?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    for action in [active, other] {
        let restored = status(&store, action.binding);
        let record = restored.latest.expect("prior send");
        assert_eq!(record.phase, NetworkPhase::Unverified);
        assert_eq!(record.action, action);
        assert_eq!(
            send(&store, action.binding, SourcePrivacy::Public).settings(),
            NetworkSettings::CLOSED
        );
    }
    Ok(())
}
