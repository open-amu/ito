//! The real driver must not disclose an identity or install routes outside
//! the approved binding, public metainfo, selected files and tracker policy.

#[path = "trackers/registration.rs"]
mod registration;
#[path = "trackers/shares.rs"]
mod shares;

use super::*;
use ito_domain::{
    NetworkCapability::{HttpTracker, HttpsTracker, Ipv6, UdpTracker},
    SelectionKey,
};
use ito_ports::network::{TrackerDriver, TrackerError, TrackerProtocol};
use std::net::{Ipv4Addr, SocketAddr};

fn register(host: &Host, task: &Task, metadata: &[u8]) -> Result<Driver, DriverError> {
    Driver::with_trackers(
        task.execution().session,
        host.history,
        task.download(),
        ManifestId::new(71).expect("layout"),
        metadata.to_vec(),
        64,
    )
}

fn tracked(metadata: Vec<u8>) -> Trial {
    Trial::registered(metadata, registered)
}

fn registered(host: &Host, task: &Task, bytes: &[u8]) -> Driver {
    wait(|| match register(host, task, bytes) {
        Ok(driver) => Some(driver),
        Err(DriverError::Pending) => None,
        Err(error) => panic!("tracker registration failed {error:?}"),
    })
}

fn step(t: &Trial, policy: &NetworkSnapshot, expected: NetworkProgress) -> NetworkAction {
    let worker = t.host.network().with_drivers(&t.driver);
    let tracker = NetworkContext {
        driver: Driver::tracker_capabilities(),
        ..context()
    };
    let observed_step = wait(|| {
        let current = worker
            .prepare(policy, t.binding)
            .expect("active participant");
        let reply = worker.drive(&current, tracker).expect("tracker route");
        (!matches!(reply, Pending(_))).then_some(reply)
    });
    assert_eq!(observed_step, expected);
    let action = committed(&t.host, t.binding);
    observed(&t.driver, &action, expected.settings());
    action
}

fn settings() -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(4), Some(100000), Some(200000)).expect("limits"),
    )
    .expect("requested tracker")
}

#[test]
fn a_bound_writer_cannot_reenter_the_registration_builders() {
    use ito_libtorrent::{DiscoveryConfig, ListenerConfig};
    use ito_ports::network::ProxyEndpoint;
    let listener = ListenerConfig::new(Ipv4Addr::new(11, 0, 0, 1), std::num::NonZeroU32::MIN, 3099)
        .expect("local");
    let proxy = ProxyEndpoint::new(3022).expect("endpoint");
    assert!(matches!(
        tracked(pieces::metadata()).driver.with_listener(listener),
        Err(DriverError::Unauthorized)
    ));
    assert!(matches!(
        tracked(pieces::metadata()).driver.with_proxy(proxy),
        Err(DriverError::Unauthorized)
    ));
    assert!(matches!(
        tracked(pieces::metadata())
            .driver
            .with_discovery(DiscoveryConfig::peer_exchange()),
        Err(DriverError::Unauthorized)
    ));
}

#[test]
fn tracker_registration_refuses_private_torrents_even_if_host_consent_is_public() {
    let t = Trial::new(pieces::metadata(), 64);
    let mut private = pieces::metadata();
    private.truncate(private.len() - 2);
    private.extend_from_slice(b"7:privatei1eee");
    let pure = formats::metadata(formats::Format::V2);
    let mut private_v2 = pure
        .strip_suffix(b"e12:piece layersdee")
        .expect("info")
        .to_vec();
    private_v2.extend_from_slice(b"7:privatei1ee12:piece layersdee");
    for denied in [private, private_v2] {
        assert!(matches!(
            register(&t.host, &t.snapshot(), &denied),
            Err(DriverError::Invalid)
        ));
    }
    t.driver.close().expect("close");
}

#[test]
fn inherited_choice_and_two_observed_stages_are_required_before_disclosing_tracker_identity() {
    for metadata in [
        pieces::metadata(),
        formats::metadata(formats::Format::Hybrid),
        formats::metadata(formats::Format::V2),
    ] {
        use ito_ports::sources::ContentId;
        let (parsed, _) = ito_libtorrent::sources::Metainfo::extract(&metadata).expect("identity");
        let topic: [u8; 20] = match parsed.metainfo_bytes().content_id() {
            ContentId::V1(hash) | ContentId::Hybrid { v1: hash, .. } => hash,
            ContentId::V2(hash) => hash[..20].try_into().expect("wire prefix"),
        };
        let t = tracked(metadata);
        let policy = configure(&t.host, settings());
        let ceiling = t.driver.network_capabilities().expect("tracked");
        use ito_domain::NetworkCapability::{LocalDiscovery, LocalNetwork, PortMapping, Utp};
        assert_eq!(
            ceiling,
            [
                OutboundTcp,
                HttpTracker,
                HttpsTracker,
                UdpTracker,
                Ipv6,
                Listen,
                Utp,
                PortMapping,
                LocalNetwork,
                LocalDiscovery
            ]
            .into()
        );
        let requested = NetworkSettings::new(ceiling, settings().limits().expect("limits"))
            .expect("full registration");
        assert_eq!(
            ceiling.intersect(t.driver.route_ceiling(requested)),
            [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker, Ipv6].into()
        );
        assert!(t.driver.network_hold(t.binding).is_some());
        step(&t, &policy, Deferred(NetworkHold::Selection));
        let key = t.confirm(&[file(1)]).latest_selection().expect("confirmed");
        let prepared = step(&t, &policy, Prepared(CLOSED));
        assert!(t.driver.tracker_identity(&prepared, key).is_err());
        let route = step(&t, &policy, Ready(settings()));
        let identity = t
            .driver
            .tracker_identity(&route, key)
            .expect("wire identity");
        assert_eq!(identity.info_hash, topic);
        assert_eq!(identity.families, ito_ports::network::PeerFamilies::Ipv4);
        assert_eq!(identity.port, None);
        assert_eq!(&identity.peer_id[..8], b"-IT0100-");
        assert_eq!((identity.uploaded, identity.downloaded), (0, 0));
        assert!(identity.left > 0);
        let again = t.driver.tracker_identity(&route, key).expect("same worker");
        assert_eq!(identity.peer_id, again.peer_id);
        assert_eq!(identity.key, again.key);
        let other = SelectionKey {
            manifest_id: ManifestId::new(800).expect("other"),
            ..key
        };
        assert!(t.driver.tracker_identity(&route, other).is_err());
        assert!(t.driver.tracker_identity(&prepared, key).is_err());
        let closed = configure(&t.host, CLOSED);
        step(&t, &closed, Ready(CLOSED));
        assert!(t.driver.tracker_identity(&route, key).is_err());
        assert!(
            t.driver
                .connect_peers(&route, key, TrackerProtocol::Http, &[])
                .is_err()
        );
        t.driver.close().expect("close");
    }
}

#[test]
fn one_invalid_endpoint_rejects_the_entire_batch_and_a_denied_origin_cannot_install_peers() {
    let t = tracked(pieces::metadata());
    let key = t.confirm(&[file(1)]).latest_selection().expect("choice");
    let policy = configure(&t.host, settings());
    step(&t, &policy, Prepared(CLOSED));
    let route = step(&t, &policy, Ready(settings()));
    let connect = |peers: &[SocketAddr]| {
        t.driver
            .connect_peers(&route, key, TrackerProtocol::Http, peers)
    };
    let local = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 6881);
    let privileged = SocketAddr::new(Ipv4Addr::new(8, 8, 8, 8).into(), 1023);
    assert_eq!(connect(&[local; 128]), Err(TrackerError::Invalid));
    assert_eq!(connect(&[local; 129]), Err(TrackerError::Limit));
    assert_eq!(
        connect(&["[2001:4860:1::1]:6881".parse().expect("IPv6")]),
        Err(TrackerError::Forbidden)
    );
    assert_eq!(connect(&[privileged]), Err(TrackerError::Invalid));
    assert_eq!(
        t.driver
            .connect_peers(&route, key, TrackerProtocol::Udp, &[]),
        Err(TrackerError::Forbidden)
    );
    assert_eq!(connect(&[]), Err(TrackerError::Cancelled));
    t.driver
        .start_transfer(&t.snapshot())
        .expect("explicit payload grant");
    assert_eq!(connect(&[]), Ok(()));
    observed(&t.driver, &route, settings());
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}

#[test]
fn nonpublic_sources_stay_closed_and_only_unclassified_sources_may_become_public() {
    for privacy in [
        SourcePrivacy::Unknown,
        SourcePrivacy::Private,
        SourcePrivacy::DeclaredPublic,
    ] {
        let t = tracked(pieces::metadata());
        t.confirm(&[file(1)]);
        let policy = configure(&t.host, settings());
        let worker = t.host.network().with_drivers(&t.driver);
        let ctx = NetworkContext {
            driver: Driver::tracker_capabilities(),
            privacy,
            ..context()
        };
        let turns = std::array::from_fn::<_, 5, _>(|_| {
            let target = worker.prepare(&policy, t.binding).expect("same writer");
            worker.drive(&target, ctx).expect("authority")
        });
        assert_eq!(turns, [Ready(CLOSED); 5]);
        let denied = committed(&t.host, t.binding);
        assert!(!denied.needs_activation());
        observed(&t.driver, &denied, CLOSED);
        if privacy != SourcePrivacy::Private {
            step(&t, &policy, Prepared(CLOSED));
            step(&t, &policy, Ready(settings()));
        }
        t.driver.close().expect("close");
    }
}

#[test]
fn a_rejected_running_change_can_reauthorize_only_the_retained_choice() {
    let t = tracked(pieces::metadata());
    let policy = configure(&t.host, settings());
    let closed = step(&t, &policy, Deferred(NetworkHold::Selection));
    for _ in 0..3 {
        assert_eq!(step(&t, &policy, Deferred(NetworkHold::Selection)), closed);
    }
    let first = t.choose(&[file(2)]);
    let task = t.accept(2, first.clone());
    step(&t, &policy, Prepared(CLOSED));
    let old = step(&t, &policy, Ready(settings()));
    t.driver.start_transfer(&task).expect("payload grant");
    let next = first
        .replace(first.manifest_id(), first.selection_version(), &[file(1)])
        .expect("replacement");
    let rejected = next.key();
    let input = SelectionInput::new(t.binding, next).expect("bounded");
    t.host
        .files(&t.root)
        .select(t.request(3), input)
        .expect("proposed");
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::PauseRequired)
    );
    assert_eq!(t.snapshot().confirmed_selection(), Some(first.key()));
    assert!(t.driver.network_hold(t.binding).is_none());
    step(&t, &policy, Prepared(CLOSED));
    let current = step(&t, &policy, Ready(settings()));
    assert_ne!(current.control_version, old.control_version);
    assert!(t.driver.tracker_identity(&old, first.key()).is_err());
    assert!(t.driver.tracker_identity(&current, rejected).is_err());
    assert!(t.driver.tracker_identity(&current, first.key()).is_ok());
    assert_eq!(step(&t, &policy, Ready(settings())), current);
    t.driver.close().expect("close");
}
