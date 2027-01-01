//! Only the managed host can authorize this isolated lookup. Revoke the
//! owner mid-transfer and require a fresh DHT reply for the missing suffix.

use super::{LOCAL, Router};
use crate::wan::{
    ManagedDir, Peer, isolated,
    managed::{PARTIAL, WAIT, add, client, file, options, outbound, ready},
    peer, poll, slots,
    tls::Dns,
};
use ito_profile::{
    Activity, Discovery, ManagedProfile, NetworkCapability::*, NetworkConditions, NetworkDenial,
    NetworkLimits, NetworkSettings, ProfileError, ReadStatus, ShutdownState, StoreFailure,
    TaskBlocker,
};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, atomic::Ordering},
};

#[test]
fn isolated_wan_managed_dht_requires_a_public_grant_before_each_download() {
    if !isolated() || std::env::var_os("ITO_WAN_NETEM").is_some() {
        return;
    }
    let _slot = slots::Slot::acquire();
    let router = router();
    private(&router);
    public(&router);
    eprintln!("ITO_LINK managed_dht=passed");
}

pub(super) fn router() -> Router {
    let mut router = Router::new(LOCAL.into());
    // The namespace can choose a different source from the router address.
    // Determine it independently without sending a packet.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).expect("route probe");
    probe.connect(router.bootstrap).expect("local interface");
    router.source = probe.local_addr().expect("assigned address").ip();
    router
}

pub(super) fn create(
    db: &ManagedDir,
    root: &ManagedDir,
    router: &Router,
    dns: &Arc<Dns>,
) -> ManagedProfile {
    let configuration = options(db, root)
        .resolver(dns.clone())
        .dht_bootstrap(&[&router.bootstrap.to_string()])
        .expect("one isolated numeric router");
    let host = ManagedProfile::create(configuration).expect("profile");
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(NetworkSettings::CLOSED)
    );
    host
}

fn private(router: &Router) {
    let before = outbound();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let host = create(&db, &root, router, &dns);
    let app = client(&host);
    let added = add(&app, &peer::private());
    ready(&app, added);
    let settings = NetworkSettings::new(
        [OutboundTcp, Dht, Pex].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("discovery");
    let grant = host
        .configure_network(settings, NetworkConditions::default())
        .expect("confirm");
    poll("private source denied by policy", || {
        let view = app.task_view(added.task).expect("private task");
        assert_eq!(view.status.discovery, Discovery::Off);
        assert_eq!(view.record.control_version, added.control_version);
        let decision = view.status.network?;
        assert_eq!(decision.network_version(), grant.policy().network_version());
        for capability in [Dht, Pex] {
            assert_eq!(decision.denial(capability), Some(NetworkDenial::Privacy));
        }
        (view.status.activity == Activity::Blocked(TaskBlocker::NetworkConditions)).then_some(())
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
    assert_eq!(outbound(), before, "no UDP datagrams or TCP opens");
}

fn public(router: &Router) {
    let before = outbound();
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let dns = Arc::new(Dns::default());
    let host = create(&db, &root, router, &dns);
    let original = client(&host);
    let added = add(&original, &peer::metainfo());
    let task = added.task;
    ready(&original, added);
    let initial = original.task_view(task).expect("unconfirmed");
    assert_eq!(initial.status.network, None);
    assert_eq!(initial.status.discovery, Discovery::Off);
    assert_eq!(outbound(), before);
    let settings = NetworkSettings::new(
        [OutboundTcp, Dht].into(),
        NetworkLimits::new(Some(16), Some(2_000_000), Some(1_000_000)).expect("rates"),
    )
    .expect("DHT only");
    let confirm = |seed: &Peer| {
        let grant = host
            .configure_network(settings, NetworkConditions::default())
            .expect("DHT");
        let origin = router.respond(None);
        assert_eq!(router.respond(Some(seed)), origin);
        (grant.policy().network_version(), origin)
    };
    let (partial, stale) = Peer::reconnectable(false);
    let (first, previous) = confirm(&partial);
    poll("four pieces from the first DHT response", || {
        let view = original.task_view(task).expect("downloading");
        let decision = view.status.network?;
        assert_eq!(decision.network_version(), first);
        assert_eq!(decision.settings(), settings);
        assert_eq!(decision.denial(Dht), None);
        assert_eq!(decision.denial(Pex), Some(NetworkDenial::NotRequested));
        (view.status.activity == Activity::Transferring
            && view.status.discovery == Discovery::Active
            && view.status.verified?.bytes == PARTIAL as u64)
            .then_some(())
    });
    assert!(!partial.disconnected(), "first peer live before withdrawal");
    host.revoke(original.scope().principal).expect("revoke");
    assert_eq!(
        original.task_view(task),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    poll("old connection closed", || {
        partial.disconnected().then_some(())
    });
    assert_eq!(partial.finish(), PARTIAL);
    let _withdrawn = released(previous);
    let switching = host
        .configure_network(
            settings,
            NetworkConditions {
                switching: true,
                ..NetworkConditions::default()
            },
        )
        .expect("hold the route closed");
    let quiet = outbound();
    let current = client(&host);
    assert_ne!(original.scope(), current.scope());
    poll("regrant alone cannot reopen discovery", || {
        let view = current.task_view(task).expect("regrant");
        let decision = view.status.network?;
        assert_eq!(
            decision.network_version(),
            switching.policy().network_version()
        );
        assert_eq!(decision.denial(Dht), Some(NetworkDenial::Switching));
        assert_eq!(view.status.discovery, Discovery::Off);
        (view.status.activity == Activity::Blocked(TaskBlocker::NetworkConditions)).then_some(())
    });
    let expected = peer::payload();
    let mut bytes = vec![0; expected.len()];
    let reader = current
        .open_reader(task, file(), WAIT)
        .expect("offline prefix");
    assert_eq!(
        reader.read_at(0, &mut bytes[..PARTIAL], WAIT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes[..PARTIAL], expected[..PARTIAL]);
    reader.cancel();
    assert_eq!(outbound(), quiet);

    let (seed, requested, release) = Peer::held_seed();
    let (fresh, origin) = confirm(&seed);
    assert_ne!(origin, previous);
    assert!(fresh > switching.policy().network_version());
    assert!(requested.recv_timeout(WAIT).expect("first request") >= peer::PREFIX_PIECES);
    poll("new active DHT grant before the seed can finish", || {
        let view = current.task_view(task).expect("resumed");
        let decision = view.status.network?;
        assert_eq!(decision.network_version(), fresh);
        assert_eq!(decision.settings(), settings);
        (view.status.discovery == Discovery::Active).then_some(())
    });
    release.send(()).expect("deliver missing pieces");
    poll("completed download", || {
        let view = current.task_view(task).expect("completed");
        assert_eq!(view.record.selection, initial.record.selection);
        assert_eq!(view.record.control_version, added.control_version);
        (view.record.completion()?.all_verified() && view.status.activity == Activity::Idle)
            .then_some(())
    });
    let reader = current.open_reader(task, file(), WAIT).expect("complete");
    assert_eq!(reader.read_at(0, &mut bytes, WAIT), Ok(ReadStatus::Ready));
    assert_eq!(bytes, expected);
    reader.cancel();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(seed.finish_resume(), (bytes.len() - PARTIAL, 0));
    assert_eq!(
        stale.accept().expect_err("stale peer").kind(),
        ErrorKind::WouldBlock
    );
    assert_eq!(dns.0.load(Ordering::Acquire), 0);
    let _closed = UdpSocket::bind(origin).expect("final DHT socket closed");
}

fn released(origin: SocketAddr) -> UdpSocket {
    poll("last DHT grant released", || {
        match UdpSocket::bind(origin) {
            Ok(socket) => Some(socket),
            Err(error) if error.kind() == ErrorKind::AddrInUse => None,
            Err(error) => panic!("cannot bind withdrawn socket: {error}"),
        }
    })
}
