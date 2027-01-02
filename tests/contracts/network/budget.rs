//! Public tracker routes share the profile's aggregate transport limits.
//! A losing activation cannot consume a send right or strand a withdrawal.

use super::{
    driver::{Driver, observed, sample},
    *,
};
use ito_domain::NetworkCapability::{HttpTracker, UdpTracker};
use ito_ports::network::{
    NetworkConnections, NetworkPhase, NetworkSessionStore, NetworkStatus, SessionPlan,
};
use ito_runtime::NetworkProgress::{Pending, Ready, Restricted};

fn status(host: &Host, binding: Binding) -> NetworkStatus {
    host.store
        .network_status(host.history, binding)
        .expect("status")
}

fn routes() -> NetworkSettings {
    requested([OutboundTcp, HttpTracker, UdpTracker].into(), 8)
}

fn tracker(feature: ito_domain::NetworkCapability) -> NetworkContext {
    NetworkContext {
        source: [OutboundTcp, feature].into(),
        ..context(SourcePrivacy::Public)
    }
}

#[test]
fn four_tracker_sessions_share_one_budget_and_a_fifth_cannot_overdraw_it() {
    let db = Database::temporary();
    let host = db.create();
    let bindings = [
        bind(&host),
        bind_task(&host, 2, 11, 21, 8),
        bind_task(&host, 3, 12, 22, 9),
        bind_task(&host, 4, 13, 23, 10),
    ];
    let last = bind_task(&host, 5, 14, 24, 11);
    let totals = db.totals();
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let initial = worker.policy().expect("initial");
    let shares = std::num::NonZeroU8::new(4).expect("four shares");
    let policy = worker
        .configure_shared(&initial, routes(), Default::default(), shares)
        .expect("share the profile");
    assert_eq!(
        worker.configure_shared(&policy, routes(), Default::default(), shares),
        Ok(policy.clone())
    );
    assert_eq!(policy.policy().settings(), routes());
    let source = tracker(HttpTracker);
    let drive = |binding| sample(&worker, &policy, binding, source);
    for binding in bindings {
        assert_eq!(drive(binding), Ok(Restricted(NetworkSettings::CLOSED)));
    }
    driver::prepare_closed(&worker, &policy, last, source);
    let share = NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(2), Some(4096), Some(1024)).expect("one quarter"),
    )
    .expect("valid allocation");
    for binding in bindings {
        assert_eq!(drive(binding), Ok(Ready(share)));
    }
    let sent = driver.actions();
    let before = status(&host, last);
    assert_eq!(drive(last), Err(StoreFailure::QuotaExceeded.into()));
    assert_eq!(status(&host, last), before);
    assert_eq!(driver.actions(), sent);
    let allocated: [u32; 3] = rusqlite::Connection::open(db.path())
        .expect("reader")
        .query_row(
            "SELECT sum(session_connections), sum(session_download), sum(session_upload)
             FROM tracker_allocations",
            [],
            |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?]),
        )
        .expect("aggregate");
    assert_eq!(allocated, [8, 16384, 4096]);
    assert_eq!(db.totals(), totals);
    host.close();

    let host = db.reopen();
    assert_eq!(host.network().policy().expect("policy"), policy);
    for binding in bindings {
        let latest = status(&host, binding).latest.expect("preserved grant");
        assert_eq!(latest.phase, NetworkPhase::Unverified);
        assert_eq!(latest.action.settings(), share);
        assert_eq!(&latest.action.policy, policy.policy());
    }
    let single = configure(&host, routes());
    assert_eq!(single.policy().budget_shares().get(), 1);
    assert_eq!(
        single.policy().network_version().get(),
        policy.policy().network_version().get() + 1
    );
    host.close();
}

#[test]
fn competing_tracker_origins_share_one_profile_and_only_a_proven_withdrawal_releases_capacity() {
    competing_sources(HttpTracker, UdpTracker);
}

#[test]
fn discovery_cannot_duplicate_the_profile_allocation() {
    competing_sources(Dht, Pex);
}

fn competing_sources(
    first_route: ito_domain::NetworkCapability,
    second_route: ito_domain::NetworkCapability,
) {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let totals = db.totals();
    let policy = configure(
        &host,
        requested([OutboundTcp, first_route, second_route].into(), 8),
    );
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let source_a = tracker(first_route);
    let source_b = tracker(second_route);
    let drive = |binding, context| sample(&worker, &policy, binding, context);
    assert_eq!(
        drive(first, source_a),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    driver::prepare_closed(&worker, &policy, second, source_b);
    assert_eq!(
        drive(first, source_a),
        Ok(Ready(requested([OutboundTcp, first_route].into(), 8)))
    );
    let published = status(&host, second);
    let sent = driver.actions();
    assert_eq!(
        drive(second, source_b),
        Err(StoreFailure::QuotaExceeded.into())
    );
    assert_eq!(status(&host, second), published);
    assert_eq!(driver.actions(), sent);
    assert!(driver.inhibitions().is_empty());

    // The old peer connection still exists during the first withdrawal.
    let closed = NetworkContext {
        output_authorized: false,
        ..source_a
    };
    driver.respond(|action| {
        let mut reply = observed(action);
        reply.connections = NetworkConnections {
            tcp_out: 1,
            ipv4: 1,
            http_tracker: 1,
            ..Default::default()
        };
        NetworkInspection::Observed(reply)
    });
    assert_eq!(drive(first, closed), Err(WorkerError::UnmatchedReply));
    assert_eq!(driver.inhibitions(), [first]);
    driver.respond(|_| NetworkInspection::Pending);
    assert_eq!(drive(first, closed), Ok(Pending(NetworkSettings::CLOSED)));
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    assert_eq!(
        drive(second, source_b),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    assert_eq!(driver.actions().len(), sent.len() + 1);
    assert_eq!(drive(first, closed), Ok(Ready(NetworkSettings::CLOSED)));
    assert_eq!(
        drive(second, source_b),
        Ok(Ready(requested([OutboundTcp, second_route].into(), 8)))
    );
    assert_eq!(driver.actions().len(), sent.len() + 2);
    assert_eq!(db.totals(), totals);
}

#[test]
fn concurrent_profile_activations_cannot_issue_twice_even_after_refreshing_the_losing_plan() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let policy = configure(&host, routes());
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    assert_eq!(
        sample(&worker, &policy, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    driver::prepare_closed(&worker, &policy, second, public);
    let activate = |binding| {
        let current = host
            .store
            .session_snapshot(host.history, binding)
            .expect("current");
        let readback = observed(&current.status.latest.as_ref().expect("prepared").action);
        SessionPlan::activate(&current.facts, &current.status, &readback).expect("eligible")
    };
    let plans = [activate(first), activate(second)];
    let gate = Barrier::new(2);
    let store = host.store.as_ref();
    let results = thread::scope(|scope| {
        plans
            .each_ref()
            .map(|plan| {
                let start = &gate;
                scope.spawn(move || {
                    start.wait();
                    store.commit_session(plan)
                })
            })
            .map(|thread| thread.join().expect("issuer"))
    });
    let (winner, loser) = match results {
        [Ok(()), Err(StoreFailure::StalePlan)] => (first, second),
        [Err(StoreFailure::StalePlan), Ok(())] => (second, first),
        other => panic!("unexpected issuances {other:?}"),
    };
    let latest = status(&host, winner).latest.expect("issued");
    assert_eq!(latest.phase, NetworkPhase::Pending);
    assert_eq!(
        sample(&worker, &policy, winner, public),
        Ok(Ready(routes()))
    );
    assert_eq!(
        store.commit_session(&activate(loser)),
        Err(StoreFailure::QuotaExceeded)
    );
    assert_eq!(
        status(&host, loser).last_issued,
        Some(latest.action.sequence)
    );
    assert_eq!(driver.actions().len(), 2);
}

#[test]
fn a_larger_grant_replaces_its_intersection_and_a_smaller_policy_can_reopen_before_withdrawal() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let both = routes().capabilities();
    let small = NetworkSettings::new(
        both,
        NetworkLimits::new(Some(1), Some(1024), Some(256)).expect("low ceiling"),
    )
    .expect("valid limits");
    let before = configure(&host, small);
    driver::prepare_closed(&worker, &before, binding, public);
    assert_eq!(sample(&worker, &before, binding, public), Ok(Ready(small)));
    let larger = configure(&host, routes());
    assert_eq!(
        sample(&worker, &larger, binding, public),
        Ok(ito_runtime::NetworkProgress::Prepared(small))
    );
    assert_eq!(
        sample(&worker, &larger, binding, public),
        Ok(Ready(routes()))
    );
    assert!(driver.inhibitions().is_empty());

    // A committed restriction may still be awaiting its first readback
    // when the process exits. The older, larger allocation is not damage.
    configure(&host, small);
    host.close();
    let host = db.reopen();
    let reduced = host.network().policy().expect("reduced");
    let pending = status(&host, binding).latest.expect("existing grant");
    assert_eq!(pending.phase, NetworkPhase::Unverified);
    assert_eq!(pending.action.settings(), routes());
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    driver.respond(|action| {
        let mut reply = observed(action);
        reply.connections = NetworkConnections {
            tcp_out: 2,
            ipv4: 2,
            http_tracker: 1,
            udp_tracker: 1,
            ..Default::default()
        };
        NetworkInspection::Observed(reply)
    });
    assert_eq!(
        sample(&worker, &reduced, binding, public),
        Err(WorkerError::UnmatchedReply)
    );
    assert_eq!(driver.inhibitions(), [binding]);
    driver.respond(|action| NetworkInspection::Observed(observed(action)));
    driver::prepare_closed(&worker, &reduced, binding, public);
    assert_eq!(sample(&worker, &reduced, binding, public), Ok(Ready(small)));
}
