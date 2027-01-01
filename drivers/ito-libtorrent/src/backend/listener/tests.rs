//! A registered interface stays inert until a compatible listener is actually
//! observed. These decision tables do not contact a host or a gateway.

#[cfg(target_os = "linux")]
mod isolated;

use super::*;
use ito_domain::{NetworkCapability::*, NetworkLimits};
use std::{net::Ipv4Addr, num::NonZeroU32};

const HOST: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 1);
const NEAR: Ipv4Addr = Ipv4Addr::new(192, 168, 253, 2);
const TOPIC: [u8; 20] = [42; 20];

fn settings<const N: usize>(caps: [NetworkCapability; N]) -> NetworkSettings {
    NetworkSettings::new(
        caps.into(),
        NetworkLimits::new(Some(3), Some(8192), Some(8192)).expect("limits"),
    )
    .expect("policy")
}

fn config(port: u16) -> ListenerConfig {
    ListenerConfig::new(HOST, NonZeroU32::MIN, port).expect("local interface")
}

#[test]
fn registration_is_bounded_and_debug_never_discloses_network_details() {
    for ip in [
        "0.0.0.0",
        "127.0.0.1",
        "169.254.1.2",
        "192.0.2.1",
        "224.0.0.1",
        "255.255.255.255",
    ] {
        assert!(ListenerConfig::new(ip.parse().expect("IPv4"), NonZeroU32::MIN, 1024).is_err());
    }
    assert!(ListenerConfig::new(HOST, NonZeroU32::MIN, 1023).is_err());
    let plain = config(1024);
    for ip in [
        "::",
        "::1",
        "::ffff:12.0.0.1",
        "fe80::1",
        "fd00::1",
        "ff02::1",
        "64:ff9b::c0a8:1",
        "2001:db8::1",
    ] {
        assert!(plain.clone().with_ipv6(ip.parse().expect("IPv6")).is_err());
    }
    assert!(plain.clone().with_mapping(HOST).is_err());
    assert!(plain.clone().with_mapping(Ipv4Addr::LOCALHOST).is_err());
    assert!(plain.clone().with_local_discovery(15).is_err());
    let ip = "2001:4860::1".parse().expect("native IPv6");
    let full = config(u16::MAX)
        .with_mapping(NEAR)
        .expect("gateway")
        .with_local_discovery(24)
        .expect("subnet")
        .with_ipv6(ip)
        .expect("IPv6");
    assert_eq!(full.endpoint(), SocketAddr::new(HOST.into(), u16::MAX));
    assert_eq!(full.ipv6(), Some(ip));
    assert_eq!(full.interface(), NonZeroU32::MIN);
    assert_eq!(full.prefix(), Some(24));
    assert!(full.mapping_enabled());
    assert_eq!(format!("{full:?}"), "ListenerConfig([redacted])");
    assert!(full.clone().with_mapping(NEAR).is_err());
    assert!(full.clone().with_local_discovery(24).is_err());
    assert!(full.with_ipv6(ip).is_err());
}

#[test]
fn no_socket_is_opened_for_a_missing_feature_or_a_privacy_conflict() {
    let plain = config(6881);
    for policy in [
        settings([Listen, PortMapping]),
        settings([Listen, Ipv6]),
        settings([Listen, LocalDiscovery, LocalNetwork]),
        settings([Listen, Proxy]),
        settings([OutboundTcp]),
        NetworkSettings::CLOSED,
    ] {
        assert_eq!(
            plain.authorize(policy, SourcePrivacy::Public),
            Err(DriverError::Unauthorized)
        );
    }
    let local = plain.with_local_discovery(24).expect("private network");
    assert_eq!(
        local.authorize(settings([Listen, LocalDiscovery]), SourcePrivacy::Public),
        Err(DriverError::Unauthorized)
    );
    for privacy in [
        SourcePrivacy::Unknown,
        SourcePrivacy::DeclaredPublic,
        SourcePrivacy::Private,
        SourcePrivacy::Public,
    ] {
        assert_eq!(
            local.authorize(settings([Listen]), privacy).is_ok(),
            matches!(privacy, SourcePrivacy::Public | SourcePrivacy::Private)
        );
        assert_eq!(
            local
                .authorize(settings([Listen, LocalDiscovery, LocalNetwork]), privacy)
                .is_ok(),
            privacy == SourcePrivacy::Public
        );
    }
}

#[test]
fn private_metadata_accepts_a_verified_listener_but_cannot_discover_or_outlive_drift() {
    let mut owner = Listener::default();
    let cfg = config(6881);
    let tcp = cfg.endpoint();
    let other = SocketAddr::new(tcp.ip(), 6882);
    let grant = settings([Listen, Utp]);
    for (endpoint, udp) in [(other, Some(1024)), (tcp, Some(1023)), (tcp, None)] {
        assert_eq!(
            owner.activate(&cfg, grant, SourcePrivacy::Private, TOPIC, endpoint, udp),
            Err(DriverError::Unauthorized)
        );
        assert!(owner.is_closed());
    }
    owner
        .activate(&cfg, grant, SourcePrivacy::Private, TOPIC, tcp, Some(1024))
        .expect("listener");
    assert_eq!(owner.discover(TOPIC), Err(DriverError::Pending));
    let now = Instant::now();
    assert_eq!(owner.inspect(tcp, Some(1024), now), Ok(Proof::Verified));
    assert_eq!(owner.discover(TOPIC), Ok(Vec::new()));
    assert_eq!(
        owner.inspect(tcp, Some(1025), now),
        Err(DriverError::Unauthorized)
    );
    assert!(owner.is_closed());
    assert_eq!(owner.discover(TOPIC), Err(DriverError::Unauthorized));
    owner.revoke(now).expect("repeat close");
}

#[test]
fn an_ipv6_only_registration_has_no_ipv4_side_effects_or_implicit_fallback() {
    let local = "2001:4860:1::1".parse().expect("IPv6");
    let listener = ListenerConfig::new_ipv6(local, NonZeroU32::MIN, 1024).expect("registration");
    assert_eq!(listener.ipv6(), Some(local));
    assert_eq!(listener.endpoint(), SocketAddr::new(local.into(), 1024));
    assert!(listener.clone().with_mapping(NEAR).is_err());
    assert!(listener.clone().with_local_discovery(24).is_err());
    assert!(listener.clone().with_ipv6(local).is_err());
    assert!(
        listener
            .authorize(settings([Listen]), SourcePrivacy::Public)
            .is_err()
    );
    assert!(
        listener
            .authorize(settings([Listen, Ipv6]), SourcePrivacy::Public)
            .is_ok()
    );
    assert!(ListenerConfig::new_ipv6(local, NonZeroU32::MIN, 1023).is_err());
    for invalid in ["::1", "::", "fe80::1", "::ffff:11.0.0.1", "2001:db8::1"] {
        assert!(
            ListenerConfig::new_ipv6(invalid.parse().expect("IPv6"), NonZeroU32::MIN, 1024)
                .is_err()
        );
    }
}
