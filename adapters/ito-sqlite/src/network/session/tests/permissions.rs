//! A publication cannot erase privacy evidence, expand the physical
//! connection budget or reuse a stale control version.

use super::*;
use crate::{
    Result, StoreError,
    network::{
        self,
        tests::validation::{inject, rejected},
    },
    open::writer,
};
use ito_domain::NetworkDenial;
use ito_ports::acceptance::Pause;

#[test]
fn the_origin_retains_independent_ceilings_and_unclamped_host_limits() -> Result<()> {
    use ito_domain::NetworkCapability::{Listen, Utp};
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("origin.db");
    let store = open(&path);
    let policy = configure(&store, i32::MAX as u32);
    let binding = bind(&store, 1);
    let initial = NetworkContext {
        build: [OutboundTcp, Dht, Pex].into(),
        driver: [OutboundTcp, Pex].into(),
        probe: [OutboundTcp, Dht, Utp].into(),
        source: [OutboundTcp, Listen].into(),
        user: [OutboundTcp].into(),
        ..context(SourcePrivacy::Public)
    };
    let plan = SessionPlan::issue(
        original(),
        &policy,
        &facts(&store, binding),
        binding,
        initial,
        &status(&store, binding),
    )
    .expect("plan")
    .expect("origin");
    store.commit_session(&plan).expect("send");
    let origin = &plan.next().action;
    assert_eq!(
        origin
            .effective()
            .settings()
            .limits()
            .expect("per session")
            .connections(),
        ito_domain::TaskLimits::DEFAULT_CONNECTIONS
    );
    assert_eq!(origin.effective().denial(Dht), Some(NetworkDenial::Driver));
    assert_eq!(origin.effective().denial(Pex), Some(NetworkDenial::Probe));
    store
        .commit_session(&confirm(&store, origin))
        .expect("confirm");
    activate(&store, origin);
    let latest = send(&store, binding, SourcePrivacy::Private);
    assert_eq!(
        latest.settings().limits().expect("physical").connections(),
        ito_domain::TaskLimits::DEFAULT_CONNECTIONS
    );
    assert_ne!(origin.effective(), latest.effective());
    store.close()?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    assert_eq!(
        store.network_origin(original(), binding),
        Ok(Some(origin.clone()))
    );
    assert_eq!(
        status(&store, binding).latest.expect("latest").action,
        latest
    );
    store.close()?;
    let db = writer(&path, existing(original()))?;
    for slot in ["origin", "latest"] {
        db.execute_batch("SAVEPOINT damage")?;
        inject(
            &db,
            "advance_session_grant",
            &format!(
                "UPDATE network_sessions SET session_connections={} WHERE slot='{slot}'",
                NetworkLimits::MAX_SESSION_CONNECTIONS + 1
            ),
        )?;
        assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    Ok(())
}

fn close_network(store: &SqliteStore, binding: Binding) -> NetworkAction {
    let snapshot = store.session_snapshot(original(), binding).expect("active");
    let closed = NetworkContext {
        output_authorized: false,
        ..context(SourcePrivacy::Private)
    };
    let plan = SessionPlan::issue(
        original(),
        &snapshot.policy,
        &snapshot.facts,
        binding,
        closed,
        &snapshot.status,
    )
    .expect("withdrawal")
    .expect("new setting");
    store.commit_session(&plan).expect("commit closed");
    plan.next().action.clone()
}

#[test]
fn even_closed_records_cannot_discard_a_private_origin() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("private.db");
    let store = open(&path);
    let binding = bind(&store, 1);
    close_network(&store, binding);
    configure(&store, 5);
    close_network(&store, binding);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    rejected(
        &db,
        "UPDATE network_sessions SET sequence=3,privacy='public' WHERE slot='latest'",
    );
    // Both decisions stay closed for lack of output authority. Recomputing
    // capability masks alone cannot catch a privacy downgrade.
    inject(
        &db,
        "advance_session_grant",
        "UPDATE network_sessions SET privacy='public' WHERE slot='latest'",
    )?;
    assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
    drop(db);
    assert!(matches!(
        writer(&path, existing(original())),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn a_pause_after_readback_requires_a_new_withdrawal_before_a_peer_can_expand() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = open(&dir.path().join("profile.db"));
    let a = bind(&store, 1);
    let b = bind(&store, 2);
    let prior = send(&store, a, SourcePrivacy::Private);
    store
        .commit_session(&confirm(&store, &prior))
        .expect("A confirmed");
    let second = send(&store, b, SourcePrivacy::Public);
    let reply = confirm(&store, &second);

    let scope = store.authorize(PrincipalId::new(1).expect("owner"))?;
    let task = facts(&store, a).task;
    let pause = Pause {
        request: RequestId::new(2).expect("request"),
        task: a.attempt.execution.task,
        expected: task.control_version(),
    };
    let request = Request {
        scope,
        window: store.issue_window(scope, NonZeroU32::new(10).expect("ttl"))?,
        command: Command::Pause(pause),
    };
    store
        .commit(request, CommitPlan::pause(&task, pause).expect("pause"))
        .expect("accept pause");
    store.commit_session(&reply).expect("B confirmed");
    let pending = status(&store, b);
    assert!(!pending.settled);
    assert_eq!(pending.published, None);
    let closed = close_network(&store, a);
    assert_ne!(prior.control_version, closed.control_version);
    store
        .commit_session(&confirm(&store, &closed))
        .expect("closed A");
    assert_eq!(status(&store, b).published, Some(closed.sequence));
    assert!(status(&store, b).settled);
    Ok(())
}
