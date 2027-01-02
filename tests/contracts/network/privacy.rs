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
        driver::prepare_closed(&worker, &open, binding, context(privacy));
        driver.respond(|action| {
            driver::connected(
                action,
                NetworkConnections {
                    tcp_out: 2,
                    ipv4: 2,
                    https_tracker: 1,
                    direct: 1,
                    ..Default::default()
                },
            )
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
        assert_eq!(still_pending.published, Some(driver.actions()[0].sequence));
        assert!(!still_pending.settled);
        assert_eq!(driver.actions().len(), 2);
        assert_eq!(driver.inspections().len(), 3);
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
        driver::prepare_closed(&worker, &policy, binding, context(privacy));
        driver.respond(|action| {
            driver::connected(
                action,
                NetworkConnections {
                    tcp_out: 1,
                    ipv4: 1,
                    direct: 1,
                    ..Default::default()
                },
            )
        });
        assert_eq!(
            driver::sample(&worker, &policy, binding, context(privacy)),
            Ok(Ready(tcp(1)))
        );
        assert!(driver.inhibitions().is_empty());
        assert_eq!(driver.actions().len(), 2);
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
    driver::prepare_closed(&worker, &policy, binding, private);
    let allowed = requested(
        [OutboundTcp, HttpsTracker, Listen, PortMapping, Ipv6, Utp].into(),
        2,
    );
    driver.respond(|action| {
        driver::connected(
            action,
            NetworkConnections {
                tcp_out: 1,
                https_tracker: 1,
                ipv4: 1,
                utp_in: 1,
                inbound: 1,
                ipv6: 1,
                ..Default::default()
            },
        )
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
        reply.dht_authorized = true;
        NetworkInspection::Observed(reply)
    });
    assert_eq!(
        driver::sample(&worker, &policy, binding, private),
        Err(WorkerError::UnmatchedReply)
    );
    assert_eq!(driver.actions()[0], first);
    assert_eq!(driver.actions().len(), 2);
    assert_eq!(driver.inspections().len(), 4);
    assert_eq!(driver.inhibitions(), [binding]);
    host.close();
}

#[test]
fn a_new_explicit_peer_permission_needs_preparation_even_when_the_tcp_settings_do_not_change() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let policy = configure(&host, tcp(1));
    let unknown = context(SourcePrivacy::Unknown);
    let declared = context(SourcePrivacy::DeclaredPublic);
    driver::prepare_closed(&worker, &policy, binding, unknown);
    assert_eq!(
        driver::sample(&worker, &policy, binding, unknown),
        Ok(Ready(tcp(1)))
    );
    assert_eq!(
        driver.actions()[1].effective().explicit_peer_denial(),
        Some(NetworkDenial::Privacy)
    );

    driver::prepare_closed(&worker, &policy, binding, declared);
    assert_eq!(driver.actions()[2].settings(), NetworkSettings::CLOSED);
    assert_eq!(
        driver::sample(&worker, &policy, binding, declared),
        Ok(Ready(tcp(1)))
    );
    assert_eq!(driver.actions()[3].effective().explicit_peer_denial(), None);
    host.close();
}
