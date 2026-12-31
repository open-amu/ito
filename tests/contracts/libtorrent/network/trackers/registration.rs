//! A registered endpoint never implies authority to open it or choose
//! a less restricted alternative when the host declines a prerequisite.

#[path = "registration/replacement.rs"]
mod replacement;

use super::*;

#[test]
fn outbound_ipv6_alone_grants_neither_a_listener_nor_tracker_disclosure() {
    use ito_domain::NetworkCapability::Ipv6;
    let t = tracked(pieces::metadata());
    let key = t.confirm(&[file(1)]).latest_selection().expect("confirmed");
    let bare = NetworkSettings::new(
        [OutboundTcp, Ipv6].into(),
        settings().limits().expect("limits"),
    )
    .expect("direct TCP");
    let policy = configure(&t.host, bare);
    step(&t, &policy, Prepared(CLOSED));
    let action = step(&t, &policy, Ready(bare));
    assert!(matches!(
        t.driver.tracker_identity(&action, key),
        Err(TrackerError::Forbidden)
    ));
    assert_eq!(
        t.driver
            .connect_peers(&action, key, TrackerProtocol::Http, &[]),
        Err(TrackerError::Forbidden)
    );
    step(&t, &configure(&t.host, CLOSED), Ready(CLOSED));
    assert!(t.driver.tracker_identity(&action, key).is_err());
    t.driver.close().expect("close");
}

#[test]
fn a_pinned_ipv6_interface_cannot_become_a_dual_outbound_registration() {
    use ito_domain::NetworkCapability::{Dht, Ipv6};
    use ito_libtorrent::{DiscoveryConfig, ListenerConfig};
    let t = Trial::registered(pieces::metadata(), |host, task, bytes| {
        let local = "2001:4860:1::1".parse().expect("valid v6");
        let config =
            ListenerConfig::new_ipv6(local, std::num::NonZeroU32::MIN, 65000).expect("IPv6 only");
        let bootstrap = SocketAddr::new(local.into(), 4096);
        let discovery = DiscoveryConfig::new(local.into(), &[bootstrap]).expect("DHT");
        registered(host, task, bytes)
            .with_listener(config)
            .expect("ceiling")
            .with_discovery(discovery)
            .expect("registration")
    });
    let requested = NetworkSettings::new(
        [OutboundTcp, Ipv6, HttpTracker, Dht].into(),
        settings().limits().expect("limits"),
    )
    .expect("direct");
    assert_eq!(t.driver.route_ceiling(requested), NetworkCapabilities::NONE);
    t.driver.close().expect("close");
}

#[test]
fn withdrawing_proxy_authority_cannot_reopen_the_same_worker_directly() {
    use ito_domain::NetworkCapability::Proxy;
    use ito_ports::network::ProxyEndpoint;
    let endpoint = ProxyEndpoint::new(19080).expect("loopback");
    let t = Trial::registered(pieces::metadata(), |host, task, bytes| {
        wait(|| match register(host, task, bytes) {
            Ok(driver) => Some(driver.with_proxy(endpoint).expect("pin")),
            Err(DriverError::Pending) => None,
            Err(error) => panic!("proxy registration failed {error:?}"),
        })
    });
    let key = t.confirm(&[file(1)]).latest_selection().expect("confirmed");
    let worker = t.host.network().with_drivers(&t.driver);
    let grant = NetworkSettings::new(
        [OutboundTcp, HttpTracker, Proxy].into(),
        settings().limits().expect("limits"),
    )
    .expect("proxied");
    let evidence = NetworkContext {
        driver: NetworkCapabilities::ALL,
        ..context()
    };
    let drive = |policy: &NetworkSnapshot| {
        wait(|| {
            let current = worker.prepare(policy, t.binding).expect("target");
            let result = worker.drive(&current, evidence).expect("route");
            (!matches!(result, Pending(_))).then_some(result)
        })
    };
    let policy = configure(&t.host, grant);
    assert_eq!(drive(&policy), Prepared(CLOSED));
    assert_eq!(drive(&policy), Ready(grant));
    let action = committed(&t.host, t.binding);
    observed(&t.driver, &action, grant);
    assert!(
        t.driver
            .tracker_identity(&action, key)
            .expect("identity")
            .proxy
            == Some(endpoint)
    );
    let direct = configure(&t.host, settings());
    for _ in 0..2 {
        assert_eq!(drive(&direct), Ready(CLOSED));
        observed(&t.driver, &committed(&t.host, t.binding), CLOSED);
    }
    assert!(t.driver.tracker_identity(&action, key).is_err());
    t.driver.close().expect("close");
}

#[test]
fn a_registered_subnet_cannot_hold_the_barrier_open_when_listening_is_denied() {
    use ito_domain::NetworkCapability::{LocalDiscovery, LocalNetwork, Utp};
    use ito_libtorrent::ListenerConfig;
    let t = Trial::registered(pieces::metadata(), |host, task, bytes| {
        let driver = wait(|| match register(host, task, bytes) {
            Ok(d) => Some(d),
            Err(DriverError::Pending) => None,
            Err(error) => panic!("registration {error:?}"),
        });
        let config = ListenerConfig::new(
            Ipv4Addr::new(192, 168, 100, 1),
            std::num::NonZeroU32::MIN,
            65000,
        )
        .expect("listener ceiling")
        .with_local_discovery(24)
        .expect("subnet");
        driver.with_listener(config).expect("register only")
    });
    t.confirm(&[file(1)]);
    let configured = NetworkSettings::new(
        [
            OutboundTcp,
            HttpTracker,
            Listen,
            LocalDiscovery,
            LocalNetwork,
            Utp,
        ]
        .into(),
        settings().limits().expect("limits"),
    )
    .expect("policy");
    let worker = t.host.network().with_drivers(&t.driver);
    let evidence = NetworkContext {
        driver: NetworkCapabilities::ALL,
        user: [OutboundTcp, HttpTracker, LocalNetwork, LocalDiscovery, Utp].into(),
        ..context()
    };
    let policy = configure(&t.host, configured);
    for expected in [Prepared(CLOSED), Ready(settings()), Ready(settings())] {
        let status = wait(|| {
            let target = worker.prepare(&policy, t.binding).expect("target");
            let reply = worker.drive(&target, evidence).expect("drive");
            (!matches!(reply, Pending(_))).then_some(reply)
        });
        assert_eq!(status, expected);
    }
    observed(&t.driver, &committed(&t.host, t.binding), settings());
    t.driver.close().expect("close");
}
