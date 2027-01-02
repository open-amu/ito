//! Denied combinations must fail before opening any route, including
//! otherwise valid proxy, listener-only, and TCP-only configurations.

use super::*;
use crate::DriverError;
use ito_domain::{NetworkCapabilities, NetworkCapability::*, NetworkLimits, NetworkSettings};

fn settings(capabilities: impl Into<NetworkCapabilities>) -> NetworkSettings {
    NetworkSettings::new(
        capabilities.into(),
        NetworkLimits::new(Some(4), Some(1), Some(1)).expect("limits"),
    )
    .expect("nonempty")
}

#[test]
fn only_explicit_private_gateways_and_nonsystem_ports_can_be_selected() {
    let good = grant(false);
    let check = |router, local, tcp, udp| {
        MappingGrant::new(router, local, good.interface(), tcp, udp).is_ok()
    };
    for gateway in [
        "0.0.0.0",
        "127.0.0.1",
        "1.1.1.1",
        "224.0.0.1",
        "100.64.0.1",
        "169.254.1.1",
        "172.32.0.1",
    ] {
        assert!(!check(
            gateway.parse().expect("IPv4"),
            good.local(),
            STREAM,
            None
        ));
    }
    for gateway in ["10.0.0.1", "192.168.0.1", "172.16.0.1", "172.31.255.254"] {
        assert!(check(
            gateway.parse().expect("IPv4"),
            good.local(),
            1024,
            Some(65535)
        ));
    }
    for local in [
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        good.gateway(),
        Ipv4Addr::BROADCAST,
    ] {
        assert!(!check(good.gateway(), local, 1024, None));
    }
    for port in [0, 1, 1023] {
        assert!(!check(good.gateway(), good.local(), port, None));
        assert!(!check(good.gateway(), good.local(), STREAM, Some(port)));
    }
}

#[test]
fn absent_authority_never_opens_a_socket() {
    for denied in [
        NetworkSettings::CLOSED,
        settings([Listen]),
        settings([PortMapping]),
        settings([Listen, PortMapping, Proxy]),
        settings([Listen, PortMapping, Utp]),
    ] {
        assert!(matches!(
            NatPmp::open(grant(false), denied),
            Err(DriverError::Unauthorized)
        ));
    }
    assert!(matches!(
        NatPmp::open(grant(true), settings([Listen, PortMapping])),
        Err(DriverError::Unauthorized)
    ));
    assert_eq!(
        grant(true).authorize(settings([Listen, PortMapping, Utp])),
        Ok(())
    );
    assert_eq!(
        grant(false).authorize(settings([Listen, PortMapping])),
        Ok(())
    );
}

#[test]
fn a_host_socket_for_a_different_route_cannot_override_the_grant() {
    let authorized = grant(false);
    let (client, _server) = sockets();
    assert!(matches!(
        NatPmp::on_socket(
            authorized,
            settings([Listen, PortMapping]),
            authorized.interface(),
            client
        ),
        Err(DriverError::Unauthorized)
    ));
    let mut router = Router::new(true);
    assert_eq!(router.mapping.revoke(router.now), MappingStatus::Released);
    assert_eq!(router.check(), MappingStatus::Released);
    router.quiet();
}
