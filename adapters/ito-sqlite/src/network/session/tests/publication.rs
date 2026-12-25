//! Publication covers all participating writers in a profile history,
//! including partial installations and same-version changes of evidence.

use super::*;
use crate::Result;
use ito_domain::NetworkDenial;
use ito_ports::{network::NetworkPhase, store::StoreFailure};

#[test]
fn a_second_send_under_the_same_version_waits_for_the_last_participant() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("policy.db");
    let store = open(&path);
    let a = bind(&store, 1);
    let b = bind(&store, 2);
    let before = facts(&store, a);
    let first = send(&store, a, SourcePrivacy::DeclaredPublic);
    let complete = confirm(&store, &first);
    let second = send(&store, b, SourcePrivacy::Public);

    store
        .commit_session(&confirm(&store, &second))
        .expect("B replies");
    assert!(!status(&store, b).settled);
    assert_eq!(status(&store, a).published, None);
    // Independent confirmations can be collected and delivered in either order.
    store.commit_session(&complete).expect("A replies");
    assert_eq!(
        store.commit_session(&complete),
        Err(StoreFailure::StalePlan)
    );
    let published = status(&store, a);
    assert!(published.settled);
    assert_eq!(published.published, Some(second.sequence));
    let active = activate(&store, &first);
    let published = status(&store, a);
    assert_eq!(published.published, Some(active.sequence));
    let third = send(&store, a, SourcePrivacy::Public);
    assert_eq!(first.policy, third.policy);
    let partial = status(&store, a);
    assert!(!partial.settled);
    assert_eq!(partial.published, published.published);
    assert_eq!(partial.last_issued, Some(third.sequence));
    let replacement = partial.latest.as_ref().expect("latest");
    assert_eq!(replacement.phase, NetworkPhase::Pending);
    assert_eq!(replacement.overlap, first.effective().settings());
    assert_eq!(facts(&store, a), before);
    store.close()?;

    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let restarted = status(&store, a);
    assert_eq!(restarted.published, partial.published);
    assert_eq!(restarted.last_issued, partial.last_issued);
    assert_eq!(restarted.other_bindings, OtherBindings::Unverified);
    assert_eq!(restarted.published_settings(), NetworkSettings::CLOSED);
    let latest = restarted.latest.expect("issued before restart");
    assert_eq!(latest.phase, NetworkPhase::Unverified);
    assert_eq!(latest.action, third);
    let origin = store
        .network_origin(original(), a)
        .expect("initial selection")
        .expect("origin");
    assert_eq!(origin, first);
    assert_eq!(origin.effective().denial(Pex), Some(NetworkDenial::Privacy));
    assert_eq!(third.effective().denial(Pex), None);
    store
        .commit_session(&confirm(&store, &third))
        .expect("latest reply");
    assert!(!status(&store, a).settled);
    assert_eq!(status(&store, b).other_bindings, OtherBindings::Confirmed);
    store
        .commit_session(&confirm(&store, &second))
        .expect("reinspect B");
    assert_eq!(status(&store, b).published, Some(third.sequence));
    assert!(status(&store, b).settled);
    Ok(())
}

#[test]
fn two_writers_cannot_issue_the_same_profile_sequence() -> Result<()> {
    use std::{sync::Barrier, thread};
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("race.db"));
    let a = issue(&store, bind(&store, 1), SourcePrivacy::Public);
    let b = issue(&store, bind(&store, 2), SourcePrivacy::Public);
    assert_eq!(a.next().action.sequence, b.next().action.sequence);
    let ready = Barrier::new(2);
    let race = |plan: &SessionPlan| {
        ready.wait();
        store.commit_session(plan)
    };
    let result = thread::scope(|threads| {
        let left = threads.spawn(|| race(&a));
        let right = race(&b);
        (left.join().expect("other writer"), right)
    });
    let (winner, loser) = match result {
        (Ok(()), Err(StoreFailure::StalePlan)) => (&a.next().action, b.next().action.binding),
        (Err(StoreFailure::StalePlan), Ok(())) => (&b.next().action, a.next().action.binding),
        outcome => panic!("expected a single send, got {outcome:?}"),
    };
    assert_eq!(store.network_origin(original(), loser), Ok(None));
    store
        .commit_session(&confirm(&store, winner))
        .expect("winner");
    let partial = status(&store, winner.binding);
    assert!(!partial.settled);
    assert_eq!(partial.published, None);
    assert_eq!(partial.published_settings(), NetworkSettings::CLOSED);
    let other = send(&store, loser, SourcePrivacy::Unknown);
    assert_eq!(other.sequence.get(), winner.sequence.get() + 1);
    store
        .commit_session(&confirm(&store, &other))
        .expect("second writer");
    assert_eq!(
        status(&store, winner.binding).published_settings(),
        NetworkSettings::CLOSED
    );
    activate(&store, winner);
    assert_eq!(
        status(&store, winner.binding).published_settings(),
        winner.effective().settings()
    );
    Ok(())
}

#[test]
fn a_new_binding_and_a_new_version_each_reopen_the_barrier() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("edit.db");
    let store = open(&path);
    let a = bind(&store, 1);
    let first = send(&store, a, SourcePrivacy::DeclaredPublic);
    store
        .commit_session(&confirm(&store, &first))
        .expect("sole writer");
    activate(&store, &first);
    assert!(status(&store, a).settled);
    let b = bind(&store, 2);
    assert!(!status(&store, a).settled);
    let old_issue = issue(&store, a, SourcePrivacy::Public);
    let second = send(&store, b, SourcePrivacy::Public);
    let old_reply = confirm(&store, &second);
    let replacement = configure(&store, 16);
    assert_ne!(first.policy, replacement);
    assert_eq!(
        store.commit_session(&old_issue),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.commit_session(&old_reply),
        Err(StoreFailure::StalePlan)
    );
    let latest = send(&store, a, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &latest))
        .expect("changed A");
    assert_eq!(
        status(&store, a).published_settings(),
        first.effective().settings()
    );
    let fourth = send(&store, b, SourcePrivacy::Private);
    assert_eq!(
        status(&store, b).published_settings(),
        NetworkSettings::CLOSED
    );
    store
        .commit_session(&confirm(&store, &fourth))
        .expect("changed B");
    assert_eq!(status(&store, a).published, Some(fourth.sequence));
    assert_eq!(status(&store, a).published_settings(), latest.settings());
    let active = activate(&store, &latest);
    assert_eq!(
        status(&store, a).published_settings(),
        latest.effective().settings()
    );
    assert_eq!(status(&store, a).published, Some(active.sequence));
    store.close()?;
    let db = crate::open::writer(&path, existing(original()))?;
    let count: usize = db.query_row("SELECT COUNT(*) FROM network_sessions", [], |r| r.get(0))?;
    assert_eq!(count, 4);
    Ok(())
}
