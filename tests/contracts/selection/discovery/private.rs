//! Two authenticated slots must never overlap on a private writer, even
//! across clones of the host scheduler or after a deferred update.

use super::*;
use ito_domain::NetworkCapability::HttpsTracker;
use ito_ports::store::StoreFailure;
use std::cell::RefCell;

struct Site<F>(F);

impl<F: Fn(u16) -> Result<TrackerReply, TrackerError>> TrackerClient for Site<F> {
    fn announce(
        &self,
        batch: TrackerSources<'_>,
        ordinal: u16,
        request: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError> {
        assert!(matches!(batch, TrackerSources::Metadata(_)));
        assert!(current());
        assert_eq!(request.protocol, TrackerProtocol::Https);
        (self.0)(ordinal)
    }
}

fn site(t: &Trial, ordinal: u16) -> TrackerTarget {
    TrackerTarget {
        slot: TrackerSlot::Metadata(NonZeroU16::new(ordinal).expect("ordinal")),
        protocol: TrackerProtocol::Https,
        ..target(t)
    }
}

#[test]
fn a_pending_resolution_keeps_the_private_slot_and_needs_no_failure_backoff() {
    let t = Trial::new();
    let policy = setup_with(
        &t,
        SourcePrivacy::Private,
        [OutboundTcp, HttpsTracker].into(),
    );
    let worker = t.host.network().with_drivers(&t.driver);
    let calls = RefCell::new(Vec::new());
    let send = |slot, time, result: Result<TrackerReply, TrackerError>| {
        let response = RefCell::new(Some(result));
        worker.announce(
            &policy,
            site(&t, slot),
            &Site(|ordinal| {
                calls.borrow_mut().push(ordinal);
                response.borrow_mut().take().expect("one call")
            }),
            &Clock(time),
            false,
        )
    };
    for tick in 0..8 {
        assert_eq!(
            send(1, tick, Err(TrackerError::Busy)),
            Err(WorkerError::Tracker(TrackerError::Busy))
        );
        assert_eq!(
            send(2, tick, Ok(reply())),
            Err(WorkerError::Tracker(TrackerError::Forbidden))
        );
        assert_eq!(t.driver.failed_site.get(), None);
        assert_eq!(t.driver.peers.get(), 0);
        assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
    }
    assert!(matches!(
        send(1, 8, Ok(reply())),
        Ok(AnnounceProgress::Sent { offered: 1, .. })
    ));
    assert!(matches!(
        send(1, 9, Err(TrackerError::Busy)),
        Ok(AnnounceProgress::Deferred(_))
    ));
    assert_eq!(calls.into_inner(), [1; 9]);
    assert_eq!(t.driver.peers.get(), 1);
    assert!(!t.driver.inhibited.get());
    assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn a_private_writer_cannot_contact_a_second_site_during_an_announcement() {
    let t = Trial::new();
    let policy = setup_with(
        &t,
        SourcePrivacy::Private,
        [OutboundTcp, HttpsTracker].into(),
    );
    let worker = t.host.network().with_drivers(&t.driver);
    let calls = RefCell::new(Vec::new());
    let nested = Site(|slot| {
        calls.borrow_mut().push(slot);
        Ok(reply())
    });
    let client = Site(|slot| {
        calls.borrow_mut().push(slot);
        let other = t.host.network().with_drivers(&t.driver);
        assert_eq!(
            other.announce(&policy, site(&t, 2), &nested, &Clock(0), false),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        Ok(reply())
    });
    let result = worker.announce(&policy, site(&t, 1), &client, &Clock(0), false);
    assert!(matches!(
        result,
        Ok(AnnounceProgress::Sent { offered: 1, .. })
    ));
    assert_eq!(calls.into_inner(), [1]);
    assert_eq!(t.driver.peers.get(), 1);
    assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn a_private_writer_stays_on_the_healthy_site_through_deferral_and_cancellation() {
    let t = Trial::new();
    let policy = setup_with(
        &t,
        SourcePrivacy::Private,
        [OutboundTcp, HttpsTracker].into(),
    );
    let worker = t.host.network().with_drivers(&t.driver);
    let calls = RefCell::new(Vec::new());
    let send = |slot, time, response: Result<TrackerReply, TrackerError>| {
        let result = RefCell::new(Some(response));
        worker.announce(
            &policy,
            site(&t, slot),
            &Site(|ordinal| {
                calls.borrow_mut().push(ordinal);
                result.borrow_mut().take().expect("single announcement")
            }),
            &Clock(time),
            false,
        )
    };
    assert!(matches!(
        send(1, 0, Ok(reply())),
        Ok(AnnounceProgress::Sent { .. })
    ));
    assert!(matches!(
        send(1, 1, Ok(reply())),
        Ok(AnnounceProgress::Deferred(_))
    ));
    assert_eq!(
        send(2, 2, Ok(reply())),
        Err(WorkerError::Tracker(TrackerError::Forbidden))
    );
    assert_eq!(
        send(1, 7200, Err(TrackerError::Cancelled)),
        Err(WorkerError::Tracker(TrackerError::Cancelled))
    );
    assert_eq!(
        send(2, 7201, Ok(reply())),
        Err(WorkerError::Tracker(TrackerError::Forbidden))
    );
    assert_eq!(calls.into_inner(), [1, 1]);
    assert_eq!(t.driver.peers.get(), 1);
    assert!(!t.driver.inhibited.get());
}

#[test]
fn replacing_a_private_route_refreshes_only_its_active_site() {
    let t = Trial::new();
    let caps = [OutboundTcp, HttpsTracker].into();
    let first = setup_with(&t, SourcePrivacy::Private, caps);
    let worker = t.host.network().with_drivers(&t.driver);
    let calls = RefCell::new(Vec::new());
    let client = Site(|slot| {
        calls.borrow_mut().push(slot);
        Ok(reply())
    });
    let send =
        |policy, slot, at| worker.announce(policy, site(&t, slot), &client, &Clock(at), false);
    assert!(matches!(
        send(&first, 1, 0),
        Ok(AnnounceProgress::Sent { .. })
    ));
    let changed = configure_route(
        &t,
        SourcePrivacy::Private,
        caps,
        NetworkLimits::new(Some(5), Some(65536), Some(8192)).expect("updated limit"),
    );
    assert_eq!(
        send(&changed, 2, 5),
        Err(WorkerError::Tracker(TrackerError::Forbidden))
    );
    assert!(matches!(
        send(&changed, 1, 5),
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Update,
            offered: 1,
            ..
        })
    ));
    assert_eq!(calls.into_inner(), [1, 1]);
    assert_eq!(t.driver.failed_site.get(), None);
    assert_eq!(t.driver.peers.get(), 2);
    assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn a_short_outage_does_not_authorize_a_private_switch_but_repeat_timeouts_do() {
    let t = Trial::new();
    let policy = setup_with(
        &t,
        SourcePrivacy::Private,
        [OutboundTcp, HttpsTracker].into(),
    );
    let worker = t.host.network().with_drivers(&t.driver);
    let mut time = 0;
    let mut send = |cause| {
        time += 7200;
        let client = Site(|_| match cause {
            Some(error) => Err(error),
            None => Ok(reply()),
        });
        worker.announce(&policy, site(&t, 1), &client, &Clock(time), false)
    };
    for cause in [
        Some(TrackerError::ConnectTimeout),
        None,
        Some(TrackerError::Timeout),
        Some(TrackerError::Busy),
        Some(TrackerError::RouteUnavailable),
        Some(TrackerError::TrustUnavailable),
        Some(TrackerError::ConnectTimeout),
    ] {
        let result = send(cause);
        match cause {
            Some(TrackerError::Timeout | TrackerError::ConnectTimeout) => {
                assert_eq!(
                    result,
                    Err(WorkerError::Tracker(TrackerError::RouteUnavailable))
                );
            }
            Some(error) => assert_eq!(result, Err(WorkerError::Tracker(error))),
            None => assert!(matches!(result, Ok(AnnounceProgress::Sent { .. }))),
        }
        assert_eq!(t.driver.failed_site.take(), None, "{cause:?}");
    }
    assert_eq!(
        send(Some(TrackerError::Timeout)),
        Err(WorkerError::Tracker(TrackerError::Timeout))
    );
    assert_eq!(t.driver.failed_site.take(), Some(site(&t, 1).slot));
    assert_eq!(
        send(Some(TrackerError::Rejected)),
        Err(WorkerError::Tracker(TrackerError::Rejected))
    );
    assert_eq!(t.driver.failed_site.take(), Some(site(&t, 1).slot));
    assert_eq!(t.driver.peers.get(), 1);
}

#[test]
fn an_older_route_timeout_cannot_confirm_a_failure_on_the_new_grant() {
    let t = Trial::new();
    let caps = [OutboundTcp, HttpsTracker].into();
    let policy = setup_with(&t, SourcePrivacy::Private, caps);
    let worker = t.host.network().with_drivers(&t.driver);
    let silent = Site(|_| Err(TrackerError::ConnectTimeout));
    let timeout =
        |policy, second| worker.announce(policy, site(&t, 1), &silent, &Clock(second), false);
    let first = Err(WorkerError::Tracker(TrackerError::RouteUnavailable));
    assert_eq!(timeout(&policy, 0), first);
    let changed = configure_route(
        &t,
        SourcePrivacy::Private,
        caps,
        NetworkLimits::new(Some(5), Some(65536), Some(8192)).expect("updated limit"),
    );
    assert_eq!(timeout(&changed, 60), first);
    assert_eq!(t.driver.failed_site.take(), None);
    assert_eq!(
        timeout(&changed, 120),
        Err(WorkerError::Tracker(TrackerError::ConnectTimeout))
    );
    assert_eq!(t.driver.failed_site.take(), Some(site(&t, 1).slot));
}

#[cfg(not(target_os = "android"))]
#[test]
fn only_a_complete_empty_answer_reports_the_active_private_site_to_the_writer() {
    use ito_tracker::{Client, MAX_DNS_ANSWERS, Resolver};
    use std::{net::Ipv4Addr, sync::Arc};

    struct Cache(Result<usize, TrackerError>);
    impl Resolver for Cache {
        fn lookup(
            &self,
            host: &str,
            _: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
        ) -> Result<usize, TrackerError> {
            assert_eq!(host, "first.invalid");
            self.0
        }
    }

    let t = Trial::new();
    let policy = setup_with(
        &t,
        SourcePrivacy::Private,
        [OutboundTcp, HttpsTracker].into(),
    );
    let worker = t.host.network().with_drivers(&t.driver);
    let first = site(&t, 1);
    for (time, answer) in [
        (0, Err(TrackerError::Unavailable)),
        (7200, Err(TrackerError::Unavailable)),
        (14400, Ok(0)),
    ] {
        let client = Client::new(Duration::from_secs(5))
            .expect("bounded")
            .with_platform_tls()
            .expect("TLS")
            .with_resolver(Arc::new(Cache(answer)));
        let attempt = ClientFn(|req: &Announce, current: &dyn Fn() -> bool| {
            client.announce("https://first.invalid/announce", req, current)
        });
        let result = worker.announce(&policy, first, &attempt, &Clock(time), false);
        assert_eq!(t.driver.private_tracker.get(), Some(first.slot));
        assert_eq!(t.driver.peers.get(), 0);
        if answer.is_ok() {
            assert_eq!(result, Err(WorkerError::Tracker(TrackerError::Unavailable)));
            assert_eq!(t.driver.failed_site.get(), Some(first.slot));
        } else {
            assert_eq!(
                result,
                Err(WorkerError::Tracker(TrackerError::RouteUnavailable))
            );
            assert_eq!(t.driver.failed_site.get(), None);
            let denied = Site(|_| panic!("a cache miss cannot authorize a switch"));
            assert_eq!(
                worker.announce(&policy, site(&t, 2), &denied, &Clock(time + 1), false),
                Err(WorkerError::Tracker(TrackerError::Forbidden))
            );
        }
    }
    assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
}
