//! A sealed source grants no authority by itself. Only a current public
//! route can deliver a candidate to the exact confirmed selection.

use super::*;
use ito_domain::{
    NetworkCapabilities,
    NetworkCapability::{HttpTracker, Ipv6, Listen, OutboundTcp, Proxy, UdpTracker},
    NetworkContext, NetworkLimits, NetworkSettings, SelectionKey, SourcePrivacy,
};
use ito_ports::{
    clock::MonotonicClock,
    network::*,
    sources::{MetadataInput, SourceKind, SourceList},
};
use ito_runtime::{
    AnnounceProgress, NetworkProgress, NetworkSnapshot, TrackerSlot, TrackerTarget, WorkerError,
};
use std::{net::SocketAddr, num::NonZeroU16, time::Duration};

#[path = "discovery/limits.rs"]
mod limits;
#[path = "discovery/driver.rs"]
mod observed;
#[path = "discovery/private.rs"]
mod private;
#[path = "discovery/reopen.rs"]
mod reopen;

struct Clock(u64);
impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        Duration::from_secs(self.0)
    }
}

struct ClientFn<F>(F);
impl<F: Fn(&Announce, &dyn Fn() -> bool) -> Result<TrackerReply, TrackerError>> TrackerClient
    for ClientFn<F>
{
    fn announce(
        &self,
        batch: TrackerSources<'_>,
        ordinal: u16,
        req: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply, TrackerError> {
        assert!(matches!(batch, TrackerSources::Metadata(_)));
        assert_eq!(ordinal, 1);
        (self.0)(req, current)
    }
}

fn reply() -> TrackerReply {
    TrackerReply {
        interval: 7200,
        min_interval: 0,
        peers: [
            "127.0.0.1:6881",
            "8.8.8.8:6881",
            "192.168.0.1:6881",
            "8.8.8.8:6881",
            "9.9.9.9:443",
            "[::ffff:8.8.8.8]:6881",
            "[2002:808:808::1]:6881",
            "[2001:db8::1]:6881",
            "[2606:4700:4700::1111]:6881",
            "[2606:4700:4700::1111]:6881",
        ]
        .map(|p| p.parse().expect("endpoint"))
        .to_vec(),
    }
}

fn target(t: &Trial) -> TrackerTarget {
    TrackerTarget {
        scope: t.client.scope,
        binding: t.binding,
        slot: TrackerSlot::Metadata(NonZeroU16::MIN),
        protocol: TrackerProtocol::Http,
    }
}

fn setup(t: &Trial, privacy: SourcePrivacy) -> NetworkSnapshot {
    setup_with(t, privacy, [OutboundTcp, HttpTracker].into())
}

fn setup_with(t: &Trial, privacy: SourcePrivacy, caps: NetworkCapabilities) -> NetworkSnapshot {
    let selected = choice(&[file(7)]);
    let mut sources = SourceList::new();
    if privacy == SourcePrivacy::Private
        && caps.contains(ito_domain::NetworkCapability::HttpsTracker)
    {
        for (tier, endpoint) in [
            (0, "https://first.invalid/announce"),
            (1, "https://second.invalid/announce"),
        ] {
            sources
                .push(SourceKind::Tracker, tier, endpoint)
                .expect("site");
        }
    } else {
        sources
            .push(SourceKind::Tracker, 0, "http://tracker.invalid/announce")
            .expect("tracker");
    }
    let metadata = MetadataInput::new(
        t.binding,
        t.snapshot().download().source,
        selected.manifest().clone(),
    )
    .expect("layout");
    t.host
        .files(&t.root)
        .sources(&ito_contracts::sources::Vault::default())
        .supplement(t.client.scope, metadata, &sources)
        .expect("outer sources");
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(2),
        t.input(selected),
        Ok,
    );
    configure_route(
        t,
        privacy,
        caps,
        NetworkLimits::new(Some(4), Some(65536), Some(8192)).expect("limits"),
    )
}

fn configure_route(
    t: &Trial,
    privacy: SourcePrivacy,
    caps: NetworkCapabilities,
    limits: NetworkLimits,
) -> NetworkSnapshot {
    let worker = t.host.network().with_drivers(&t.driver);
    let all = NetworkCapabilities::ALL;
    let context = NetworkContext {
        build: all,
        driver: all,
        probe: all,
        user: all,
        source: all,
        privacy,
        output_authorized: true,
    };
    let settings = NetworkSettings::new(caps, limits).expect("settings");
    let policy = worker
        .configure(
            &worker.policy().expect("policy"),
            settings,
            Default::default(),
        )
        .expect("configure");
    let step = || {
        worker.drive(
            &worker.prepare(&policy, t.binding).expect("prepare"),
            context,
        )
    };
    assert!(matches!(step(), Ok(NetworkProgress::Prepared(_))));
    assert!(matches!(step(), Ok(NetworkProgress::Ready(_))));
    policy
}

#[test]
fn only_fresh_global_candidates_arrive_once_and_the_station_interval_is_respected() {
    let t = Trial::new();
    let policy = setup(&t, SourcePrivacy::Public);
    let worker = t.host.network().with_drivers(&t.driver);
    let send = |second, stop| {
        worker.announce(
            &policy,
            target(&t),
            &ClientFn(|_: &Announce, current: &dyn Fn() -> bool| {
                assert!(current());
                Ok(reply())
            }),
            &Clock(second),
            stop,
        )
    };
    let after = Duration::from_secs(7200);
    assert_eq!(
        send(1, false),
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Started,
            offered: 1,
            after
        })
    );
    assert_eq!(
        send(2, false),
        Ok(AnnounceProgress::Deferred(after - Duration::from_secs(1)))
    );
    assert_eq!(
        send(7201, false),
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Update,
            offered: 1,
            after
        })
    );
    assert_eq!(
        send(7202, true),
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Stopped,
            offered: 0,
            after
        })
    );
    assert_eq!(t.driver.peers.get(), 2);
}

#[test]
fn withdrawal_after_a_reply_discards_the_batch_without_an_early_announcement() {
    struct CancelAfterReply(std::cell::Cell<usize>);
    impl TrackerClient for CancelAfterReply {
        fn is_cancelled(&self) -> bool {
            self.0.get() != 0
        }

        fn announce(
            &self,
            _: TrackerSources<'_>,
            _: u16,
            _: &Announce,
            current: &dyn Fn() -> bool,
        ) -> Result<TrackerReply, TrackerError> {
            assert!(current());
            self.0.set(self.0.get() + 1);
            Ok(reply())
        }
    }

    let t = Trial::new();
    let policy = setup(&t, SourcePrivacy::Public);
    let worker = t.host.network().with_drivers(&t.driver);
    let client = CancelAfterReply(Default::default());
    assert_eq!(
        worker.announce(&policy, target(&t), &client, &Clock(1), false),
        Err(WorkerError::Tracker(TrackerError::Cancelled))
    );
    let fresh = ClientFn(|_: &Announce, _: &dyn Fn() -> bool| panic!("early retry"));
    assert_eq!(
        worker.announce(&policy, target(&t), &fresh, &Clock(2), false),
        Ok(AnnounceProgress::Deferred(Duration::from_secs(7199)))
    );
    assert_eq!(client.0.get(), 1);
    assert_eq!(t.driver.peers.get(), 0);
    let changed = configure_route(
        &t,
        SourcePrivacy::Public,
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(5), Some(65536), Some(8192)).expect("updated limit"),
    );
    assert_eq!(
        worker.announce(&changed, target(&t), &client, &Clock(4), false),
        Err(WorkerError::Tracker(TrackerError::Cancelled))
    );
    assert_eq!(
        worker.announce(&changed, target(&t), &fresh, &Clock(5), false),
        Ok(AnnounceProgress::WaitingForInterval(Duration::from_secs(1)))
    );
    let empty = ClientFn(|_: &Announce, _: &dyn Fn() -> bool| {
        Ok(TrackerReply {
            peers: Vec::new(),
            ..reply()
        })
    });
    assert!(matches!(
        worker.announce(&changed, target(&t), &empty, &Clock(6), false),
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Update,
            offered: 0,
            ..
        })
    ));
    assert_eq!(client.0.get(), 1);
    assert_eq!(t.driver.peers.get(), 0);
    assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn revocation_during_io_can_take_the_binding_turn_and_discards_even_a_successful_reply() {
    let t = Trial::new();
    let policy = setup(&t, SourcePrivacy::Public);
    let worker = t.host.network().with_drivers(&t.driver);
    let result = worker.announce(
        &policy,
        target(&t),
        &ClientFn(|_: &Announce, current: &dyn Fn() -> bool| {
            assert!(current());
            let closed = worker
                .configure(&policy, NetworkSettings::CLOSED, Default::default())
                .expect("withdraw");
            let target = worker.prepare(&closed, t.binding).expect("prepare closure");
            let all = NetworkCapabilities::ALL;
            let context = NetworkContext {
                build: all,
                driver: all,
                user: all,
                probe: all,
                source: all,
                privacy: SourcePrivacy::Public,
                output_authorized: true,
            };
            assert!(worker.drive(&target, context).is_ok());
            assert!(!current());
            Ok(reply())
        }),
        &Clock(0),
        false,
    );
    assert_eq!(result, Err(WorkerError::Storage(StoreFailure::StalePlan)));
    assert_eq!(t.driver.peers.get(), 0);
}

#[test]
fn unproven_or_private_origins_and_an_ungranted_protocol_never_reach_the_client() {
    for privacy in [
        SourcePrivacy::Private,
        SourcePrivacy::Unknown,
        SourcePrivacy::DeclaredPublic,
        SourcePrivacy::Public,
    ] {
        let t = Trial::new();
        let policy = setup(&t, privacy);
        let mut target = target(&t);
        if privacy == SourcePrivacy::Public {
            target.protocol = TrackerProtocol::Udp;
        }
        let result = t.host.network().with_drivers(&t.driver).announce(
            &policy,
            target,
            &ClientFn(|_: &Announce, _: &dyn Fn() -> bool| panic!("unauthorized")),
            &Clock(0),
            false,
        );
        assert_eq!(result, Err(WorkerError::Tracker(TrackerError::Forbidden)));
        assert_eq!(t.driver.peers.get(), 0);
    }
}
