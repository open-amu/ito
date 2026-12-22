//! Budget by actual reply length and enforce one cadence across worker clones.

use super::*;

#[test]
fn a_tracker_port_must_agree_with_both_the_live_listener_and_route() {
    let outbound = NetworkCapabilities::from([OutboundTcp, HttpTracker]);
    let listening = [OutboundTcp, HttpTracker, Listen].into();
    let proxied = [OutboundTcp, HttpTracker, Proxy].into();
    for (caps, port, allowed) in [
        (outbound, 0, true),
        (outbound, 1024, false),
        (listening, 0, false),
        (listening, 1023, false),
        (listening, 1024, true),
        (listening, u16::MAX, true),
        (proxied, 0, true),
        (proxied, u16::MAX, false),
    ] {
        let t = Trial::new();
        let policy = setup_with(&t, SourcePrivacy::Public, caps);
        t.driver.tracker_port.set(NonZeroU16::new(port));
        let client = ClientFn(|request: &Announce, _: &dyn Fn() -> bool| {
            assert!(allowed, "inconsistent listener reached a tracker");
            assert_eq!(request.port, NonZeroU16::new(port));
            assert_eq!(request.proxy.is_some(), caps.contains(Proxy));
            Ok(reply())
        });
        let sent = t.host.network().with_drivers(&t.driver).announce(
            &policy,
            target(&t),
            &client,
            &Clock(0),
            false,
        );
        if allowed {
            assert!(matches!(sent, Ok(AnnounceProgress::Sent { .. })));
        } else {
            assert_eq!(sent, Err(WorkerError::Tracker(TrackerError::Forbidden)));
        }
        assert_eq!(t.driver.peers.get(), usize::from(allowed));
    }
}

#[test]
fn transient_failures_back_off_and_multiple_workers_cannot_double_announce() {
    let t = Trial::new();
    let policy = setup(&t, SourcePrivacy::Public);
    let run = |time, client: &dyn TrackerClient| {
        t.host.network().with_drivers(&t.driver).announce(
            &policy,
            target(&t),
            client,
            &Clock(time),
            false,
        )
    };
    let failed = ClientFn(|_: &Announce, _: &dyn Fn() -> bool| Err(TrackerError::Timeout));
    let client = ClientFn(|_: &Announce, _: &dyn Fn() -> bool| {
        assert_eq!(
            run(0, &failed),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        Err(TrackerError::Timeout)
    });
    assert_eq!(
        run(0, &client),
        Err(WorkerError::Tracker(TrackerError::Timeout))
    );
    let Ok(AnnounceProgress::Deferred(wait)) = run(0, &failed) else {
        panic!("backoff")
    };
    assert!((10..=11).contains(&wait.as_secs()));
    assert_eq!(
        run(wait.as_secs(), &failed),
        Err(WorkerError::Tracker(TrackerError::Timeout))
    );
    let Ok(AnnounceProgress::Deferred(next)) = run(wait.as_secs(), &failed) else {
        panic!("backoff")
    };
    assert!(next >= 2 * Duration::from_secs(10));
}

#[test]
fn enforce_peer_and_interval_limits_before_deduplication_and_do_not_count_spare_capacity() {
    for (count, interval, error) in [
        (128, 86400, None),
        (129, 86400, Some(TrackerError::Limit)),
        (1, 0, Some(TrackerError::Malformed)),
        (1, 86401, Some(TrackerError::Limit)),
    ] {
        let t = Trial::new();
        let policy = setup(&t, SourcePrivacy::Public);
        let send = ClientFn(|_: &Announce, _: &dyn Fn() -> bool| {
            let mut peers = Vec::with_capacity(256);
            peers.resize(count, "8.8.8.8:6881".parse().expect("global"));
            Ok(TrackerReply { interval, peers })
        });
        let step = t.host.network().with_drivers(&t.driver).announce(
            &policy,
            target(&t),
            &send,
            &Clock(10),
            false,
        );
        assert_eq!(step.err(), error.map(WorkerError::Tracker));
        assert_eq!(t.driver.peers.get(), usize::from(error.is_none()));
    }
}

#[test]
fn a_stale_control_version_cannot_use_a_prior_verified_assignment() {
    let t = Trial::new();
    let policy = setup(&t, SourcePrivacy::Public);
    let request = t.client.pause(
        3,
        t.snapshot().execution().task,
        t.snapshot().control_version(),
    );
    let send = ClientFn(|_: &Announce, current: &dyn Fn() -> bool| {
        assert!(current());
        t.host.service.submit(request).expect("pause");
        assert!(!current());
        Ok(reply())
    });
    assert_eq!(
        t.host.network().with_drivers(&t.driver).announce(
            &policy,
            target(&t),
            &send,
            &Clock(0),
            false
        ),
        Err(WorkerError::Tracker(TrackerError::Cancelled))
    );
    assert_eq!(t.driver.peers.get(), 0);
}

#[test]
fn physical_drift_while_waiting_closes_the_live_route_before_delivering_candidates() {
    let t = Trial::new();
    let policy = setup(&t, SourcePrivacy::Public);
    let send = ClientFn(|_: &Announce, current: &dyn Fn() -> bool| {
        assert!(current());
        t.driver.drift.set(true);
        Ok(reply())
    });
    let step = t.host.network().with_drivers(&t.driver).announce(
        &policy,
        target(&t),
        &send,
        &Clock(0),
        false,
    );
    assert_eq!(step, Err(WorkerError::UnmatchedReply));
    assert_eq!(t.driver.peers.get(), 0);
    assert!(t.driver.inhibited.get());
    let status = t
        .host
        .store
        .network_status(t.host.history, t.binding)
        .expect("status");
    assert_eq!(
        status.latest.expect("issued").phase,
        NetworkPhase::Unverified
    );
    assert!(!status.settled);
}
