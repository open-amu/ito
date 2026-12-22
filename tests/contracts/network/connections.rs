//! A live route needs a current origin and address grant. Web seeds use
//! independent authority but still consume the same connection budget.

use super::{
    driver::{Driver, connected, sample},
    *,
};
use ito_domain::{
    NetworkCapability::{HttpsTracker, LocalNetwork, WebSeed},
    PeerOrigin,
};
use ito_ports::network::{NetworkAction, NetworkConnections, NetworkSessionStore};
use ito_runtime::NetworkProgress::Ready;

#[test]
fn web_seeds_need_no_peer_transport_but_count_once_towards_the_session_limit() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let only_seed = requested([WebSeed].into(), 1);
    let policy = configure(&host, only_seed);
    driver::prepare_closed(&worker, &policy, binding, public);
    driver.respond(|action| {
        connected(
            action,
            NetworkConnections {
                tcp_out: 1,
                web_seed: 1,
                ipv4: 1,
                ..Default::default()
            },
        )
    });
    assert_eq!(
        sample(&worker, &policy, binding, public),
        Ok(Ready(only_seed))
    );
    driver.respond(|action| {
        connected(
            action,
            NetworkConnections {
                tcp_out: 2,
                web_seed: 2,
                ipv4: 2,
                ..Default::default()
            },
        )
    });
    assert_eq!(
        sample(&worker, &policy, binding, public),
        Err(WorkerError::UnmatchedReply)
    );
    assert_eq!(driver.actions().len(), 2);
    assert_eq!(driver.inhibitions(), [binding]);
    host.close();
}

#[test]
fn a_remaining_local_peer_blocks_withdrawal_even_if_its_transport_and_origin_stay_authorized() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let local = requested([OutboundTcp, LocalNetwork].into(), 1);
    let policy = configure(&host, local);
    driver::prepare_closed(&worker, &policy, binding, public);
    driver.respond(|action| {
        connected(
            action,
            NetworkConnections {
                tcp_out: 1,
                ipv4: 1,
                direct: 1,
                local_network: 1,
                ..Default::default()
            },
        )
    });
    assert_eq!(sample(&worker, &policy, binding, public), Ok(Ready(local)));
    let restricted = configure(&host, tcp(1));
    assert_eq!(
        sample(&worker, &restricted, binding, public),
        Err(WorkerError::UnmatchedReply)
    );
    assert!(
        !host
            .store
            .network_status(host.history, binding)
            .expect("blocked")
            .settled
    );
    assert_eq!(driver.inhibitions(), [binding]);
    driver.respond(|action| NetworkInspection::Observed(driver::observed(action)));
    assert_eq!(
        sample(&worker, &restricted, binding, public),
        Ok(Ready(tcp(1)))
    );
    assert_eq!(driver.actions().len(), 3);
    host.close();
}

fn tracked(action: &NetworkAction) -> NetworkInspection {
    let origin = action.effective().peer_origin(
        &[PeerOrigin::Dht, PeerOrigin::HttpsTracker],
        action.settings(),
    );
    if action.settings() == NetworkSettings::CLOSED {
        assert_eq!(origin, None);
        return NetworkInspection::Observed(driver::observed(action));
    }
    assert_eq!(origin, Some(PeerOrigin::HttpsTracker));
    connected(
        action,
        NetworkConnections {
            tcp_out: 1,
            ipv4: 1,
            https_tracker: 1,
            ..Default::default()
        },
    )
}

#[test]
fn a_tracker_and_dht_candidate_counts_as_one_peer_even_after_dht_is_withdrawn() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let both = requested([OutboundTcp, HttpsTracker, Dht].into(), 1);
    let policy = configure(&host, both);
    driver.respond(tracked);
    driver::prepare_closed(&worker, &policy, binding, public);
    assert_eq!(sample(&worker, &policy, binding, public), Ok(Ready(both)));
    let site = requested([OutboundTcp, HttpsTracker].into(), 1);
    let restricted = configure(&host, site);
    assert_eq!(
        sample(&worker, &restricted, binding, public),
        Ok(Ready(site))
    );
    assert!(driver.inhibitions().is_empty());
    assert_eq!(driver.actions().len(), 3);
    host.close();
}
