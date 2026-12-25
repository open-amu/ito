//! A later inspection can withdraw physical proof independently of the
//! policy. It cannot issue another send or unlock the rest of the profile.

use super::*;
use crate::{
    Result, StoreError,
    network::{
        self,
        tests::validation::{inject, rejected},
    },
    open::writer,
};
use ito_ports::{network::NetworkPhase, store::StoreFailure};

fn invalidate(store: &SqliteStore, action: &NetworkAction) -> SessionPlan {
    SessionPlan::invalidate(
        &facts(store, action.binding),
        &status(store, action.binding),
        action,
    )
    .expect("previous physical proof")
}

#[test]
fn withdrawing_a_published_observation_blocks_peers_until_exact_reinspection() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("inspection.db");
    let store = open(&path);
    let a = bind(&store, 1);
    let old = send(&store, a, SourcePrivacy::DeclaredPublic);
    store
        .commit_session(&confirm(&store, &old))
        .expect("publish");
    activate(&store, &old);
    let current = send(&store, a, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &current))
        .expect("expand");
    let current = activate(&store, &current);
    let verified = status(&store, a);
    assert_ne!(
        verified.latest.as_ref().expect("current").overlap,
        NetworkSettings::CLOSED
    );
    assert!(verified.settled);
    let lost = invalidate(&store, &current);
    store.commit_session(&lost).expect("withdraw readback");
    assert_eq!(store.commit_session(&lost), Err(StoreFailure::StalePlan));
    let missing = status(&store, a);
    assert_eq!(missing.published, verified.published);
    assert_eq!(missing.last_issued, verified.last_issued);
    assert_eq!(missing.published_settings(), NetworkSettings::CLOSED);
    assert!(!missing.settled);
    let record = missing.latest.as_ref().expect("inspection required");
    assert_eq!(record.action, current);
    assert_eq!(record.phase, NetworkPhase::Unverified);
    assert_eq!(record.overlap, NetworkSettings::CLOSED);
    store.close()?;

    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(status(&store, a), missing);
    assert_eq!(store.network_origin(original(), a), Ok(Some(old)));
    let b = bind(&store, 2);
    let peer = send(&store, b, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &peer))
        .expect("peer confirmed");
    assert_eq!(status(&store, b).published, verified.published);
    assert_eq!(
        status(&store, b).published_settings(),
        NetworkSettings::CLOSED
    );
    let fresh = confirm(&store, &current);
    store.commit_session(&fresh).expect("fresh physical proof");
    let published = status(&store, a);
    assert!(published.settled);
    assert_eq!(published.published, Some(peer.sequence));
    assert_eq!(published.last_issued, Some(peer.sequence));
    assert_eq!(
        published.published_settings(),
        current.effective().settings()
    );
    assert_eq!(status(&store, b).published_settings(), peer.settings());
    Ok(())
}

#[test]
fn a_replacement_supersedes_unverified_proof_without_inheriting_its_grant() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("replace.db"));
    let a = bind(&store, 1);
    let grant = send(&store, a, SourcePrivacy::DeclaredPublic);
    store
        .commit_session(&confirm(&store, &grant))
        .expect("readback");
    let grant = activate(&store, &grant);
    store
        .commit_session(&invalidate(&store, &grant))
        .expect("physical proof lost");
    let delayed = confirm(&store, &grant);
    let replacement = send(&store, a, SourcePrivacy::Public);
    assert_eq!(replacement.sequence.get(), grant.sequence.get() + 1);
    assert_eq!(store.commit_session(&delayed), Err(StoreFailure::StalePlan));
    assert_eq!(
        status(&store, a).published_settings(),
        NetworkSettings::CLOSED
    );
    store
        .commit_session(&confirm(&store, &replacement))
        .expect("new readback");
    assert_eq!(status(&store, a).published, Some(replacement.sequence));
    Ok(())
}

#[test]
fn losing_physical_proof_must_never_preserve_an_overlap_or_edit_the_action() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("guards.db");
    let store = open(&path);
    let a = bind(&store, 1);
    let first = send(&store, a, SourcePrivacy::DeclaredPublic);
    store
        .commit_session(&confirm(&store, &first))
        .expect("first observation");
    activate(&store, &first);
    let current = send(&store, a, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &current))
        .expect("expanded");
    store.close()?;
    let db = writer(&path, existing(original()))?;
    rejected(
        &db,
        "UPDATE network_sessions SET phase='unverified' WHERE slot='latest'",
    );
    rejected(
        &db,
        "UPDATE network_sessions SET phase='unverified',sequence=42,
        overlap_mask=0,overlap_connections=NULL,overlap_download=NULL,overlap_upload=NULL
        WHERE slot='latest'",
    );
    inject(
        &db,
        "advance_network_session",
        "UPDATE network_sessions SET phase='unverified' WHERE slot='latest'",
    )?;
    assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_pending_grant_can_only_lose_an_existing_overlap_and_cannot_regain_it_on_reopen() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("pending.db");
    let store = open(&path);
    let binding = bind(&store, 1);
    let initial = send(&store, binding, SourcePrivacy::Public);
    let no_grant =
        || SessionPlan::invalidate(&facts(&store, binding), &status(&store, binding), &initial);
    assert!(no_grant().is_err());
    store
        .commit_session(&confirm(&store, &initial))
        .expect("publish");
    let initial = activate(&store, &initial);
    configure(&store, 8);
    let wider = send(&store, binding, SourcePrivacy::Public);
    let stale = confirm(&store, &wider);
    assert_eq!(
        status(&store, binding).published_settings(),
        initial.effective().settings()
    );
    let lost = invalidate(&store, &wider);
    store
        .commit_session(&lost)
        .expect("discard pending overlap");
    assert_eq!(store.commit_session(&stale), Err(StoreFailure::StalePlan));
    assert_eq!(store.commit_session(&lost), Err(StoreFailure::StalePlan));
    let expected = status(&store, binding);
    assert_eq!(expected.published_settings(), NetworkSettings::CLOSED);
    assert_eq!(expected.last_issued, Some(wider.sequence));
    assert_eq!(expected.published, Some(initial.sequence));
    store.close()?;

    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(status(&store, binding), expected);
    store
        .commit_session(&confirm(&store, &wider))
        .expect("fresh observation");
    assert_eq!(
        status(&store, binding).published_settings(),
        wider.settings()
    );
    activate(&store, &wider);
    assert_eq!(
        status(&store, binding).published_settings(),
        wider.effective().settings()
    );
    Ok(())
}
