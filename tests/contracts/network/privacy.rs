//! Tracker-only sources may listen after private metadata is verified.
//! Outbound accounting must still rule out bypasses of site discovery.

use super::{
    driver::{Driver, observed},
    *,
};
use ito_domain::NetworkCapability::{HttpsTracker, Ipv6, Listen, PortMapping, Utp};
use ito_ports::network::{NetworkConnections, NetworkSessionStore};
use ito_runtime::NetworkProgress::Ready;

#[test]
fn a_balanced_outbound_count_cannot_hide_direct_peers_when_only_tracker_candidates_are_allowed() {
    for privacy in [SourcePrivacy::Private, SourcePrivacy::Unknown] {
        let db = Database::temporary();
        let host = db.create();
        let binding = bind(&host);
        let driver = Driver::new(&host);
        let worker = host.network().with_drivers(&driver);
        let settings = requested([OutboundTcp, HttpsTracker].into(), 5);
        let open = configure(&host, settings);
        driver.respond(|action| {
            let mut reply = observed(action);
            reply.connections = NetworkConnections {
                tcp_out: 2,
                ipv4: 2,
                https_tracker: 1,
                direct: 1,
                ..Default::default()
            };
            NetworkInspection::Observed(reply)
        });
        assert_eq!(
            driver::sample(&worker, &open, binding, context(privacy)),
            Err(WorkerError::UnmatchedReply)
        );
        assert_eq!(driver.inhibitions(), [binding]);
        let still_pending = host
            .store
            .network_status(host.history, binding)
            .expect("mismatch");
        assert_eq!(still_pending.published, None);
        assert!(!still_pending.settled);
        assert_eq!(driver.actions().len(), 1);
        assert_eq!(driver.inspections().len(), 1);
        host.close();
    }
}

#[test]
fn both_declared_and_verified_public_sources_can_authorize_an_explicit_peer() {
    for privacy in [SourcePrivacy::DeclaredPublic, SourcePrivacy::Public] {
        let db = Database::temporary();
        let host = db.create();
        let binding = bind(&host);
        let driver = Driver::new(&host);
        let worker = host.network().with_drivers(&driver);
        let policy = configure(&host, tcp(1));
        driver.respond(|action| {
            let mut reply = observed(action);
            reply.connections = NetworkConnections {
                tcp_out: 1,
                ipv4: 1,
                direct: 1,
                ..Default::default()
            };
            NetworkInspection::Observed(reply)
        });
        assert_eq!(
            driver::sample(&worker, &policy, binding, context(privacy)),
            Ok(Ready(tcp(1)))
        );
        assert!(driver.inhibitions().is_empty());
        assert_eq!(driver.actions().len(), 1);
        host.close();
    }
}

#[test]
fn verified_private_metadata_can_accept_an_ipv6_handshake_while_only_site_peers_connect_outbound() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let policy = configure(
        &host,
        requested(
            [
                OutboundTcp,
                HttpsTracker,
                Listen,
                PortMapping,
                Ipv6,
                Utp,
                Dht,
            ]
            .into(),
            2,
        ),
    );
    let private = context(SourcePrivacy::Private);
    let allowed = requested(
        [OutboundTcp, HttpsTracker, Listen, PortMapping, Ipv6, Utp].into(),
        2,
    );
    driver.respond(|action| {
        let mut reply = observed(action);
        reply.connections = NetworkConnections {
            tcp_out: 1,
            https_tracker: 1,
            ipv4: 1,
            utp_in: 1,
            inbound: 1,
            ipv6: 1,
            ..Default::default()
        };
        NetworkInspection::Observed(reply)
    });
    assert_eq!(
        driver::sample(&worker, &policy, binding, private),
        Ok(Ready(allowed))
    );
    let first = host
        .store
        .network_origin(host.history, binding)
        .expect("origin")
        .expect("issued");
    assert_eq!(first.effective().denial(Dht), Some(NetworkDenial::Privacy));
    assert!(driver.inhibitions().is_empty());

    // A durable confirmation is not proof that the live listener stayed within policy.
    driver.respond(|action| {
        let mut reply = observed(action);
        reply.dht_running = true;
        NetworkInspection::Observed(reply)
    });
    assert_eq!(
        driver::sample(&worker, &policy, binding, private),
        Err(WorkerError::UnmatchedReply)
    );
    assert_eq!(driver.actions(), [first]);
    assert_eq!(driver.inspections().len(), 2);
    assert_eq!(driver.inhibitions(), [binding]);
    host.close();
}
