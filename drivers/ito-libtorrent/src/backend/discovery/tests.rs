//! A family, bootstrap list and listener must agree before opening a DHT socket.

use super::*;
use ito_domain::NetworkCapability::{Dht, Pex};
use std::{
    net::{Ipv4Addr, Ipv6Addr},
    num::NonZeroU32,
};

const V4: Ipv4Addr = Ipv4Addr::new(11, 0, 0, 1);
const V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 1);

#[test]
fn peer_exchange_alone_has_no_dht_or_interface_requirement() {
    let config = DiscoveryConfig::peer_exchange();
    assert!(config.capabilities().contains(Pex));
    assert!(!config.capabilities().contains(Dht));
    assert!(!config.supports(None, false));
    assert!(matches!(
        config.open(None, false, [1; 20]),
        Err(DriverError::Unauthorized)
    ));
}

#[test]
fn dual_stack_bootstrap_counts_both_families_and_rejects_incomplete_grants() {
    let v6 = SocketAddr::new(V6.into(), 6881);
    let peers: Vec<_> = (1024..1040)
        .map(|port| SocketAddr::new(V4.into(), port))
        .collect();
    let v4 = |count| DiscoveryConfig::new(V4.into(), &peers[..count]);
    assert!(v4(0).is_err());
    assert!(v4(16).expect("full").with_family(V6.into(), &[v6]).is_err());
    assert!(
        v4(1)
            .expect("valid")
            .with_family(V4.into(), &peers)
            .is_err()
    );
    assert!(DiscoveryConfig::new(V6.into(), &peers).is_err());
    assert!(DiscoveryConfig::new(V4.into(), &[v6]).is_err());
    assert!(DiscoveryConfig::new(V6.into(), &[v6, v6]).is_err());
    let dual = v4(15)
        .expect("IPv4")
        .with_family(V6.into(), &[v6])
        .expect("dual");
    let listener = ListenerConfig::new(V4, NonZeroU32::MIN, 5821)
        .expect("base")
        .with_ipv6(V6)
        .expect("dual");
    assert_eq!(dual.enabled(Some(&listener), true).count(), 2);
    assert_eq!(dual.enabled(Some(&listener), false).count(), 1);
    let only = ListenerConfig::new_ipv6(V6, NonZeroU32::MIN, 5821).expect("IPv6");
    assert_eq!(dual.enabled(Some(&only), true).count(), 1);
    assert!(!dual.supports(Some(&only), false));
    let other = ListenerConfig::new_ipv6(
        "2001:4860:1::2".parse().expect("other"),
        NonZeroU32::MIN,
        5821,
    )
    .expect("other");
    assert!(!dual.supports(Some(&other), true));
    let six = DiscoveryConfig::new(V6.into(), &[v6]).expect("single");
    assert!(!six.supports(None, true));
    assert!(six.supports(Some(&listener), true));
}

#[test]
fn shared_ipv4_is_only_a_local_read_only_dht_source() {
    let public = SocketAddr::new(V4.into(), 6881);
    for ip in ["100.64.0.0", "100.64.0.1", "100.127.255.255"] {
        let local: Ipv4Addr = ip.parse().expect("shared IPv4");
        let peer = SocketAddr::new(local.into(), 6881);
        assert!(!AddressScope::public_peer(peer));
        assert!(DiscoveryConfig::new(V4.into(), &[public, peer]).is_err());
        assert!(DiscoveryConfig::new(local.into(), &[peer]).is_err());
        assert!(ListenerConfig::new(local, NonZeroU32::MIN, 6881).is_err());
        let config = DiscoveryConfig::new(local.into(), &[public]).expect("read-only DHT bind");
        assert!(config.supports(None, false));
    }
}

#[test]
fn local_nat_binding_never_makes_a_private_bootstrap_eligible() {
    let public = SocketAddr::new(V4.into(), 6881);
    for local in ["10.0.0.1", "172.16.0.1", "172.31.255.1", "192.168.1.1"] {
        let local = local.parse().expect("local interface");
        assert!(DiscoveryConfig::new(local, &[public]).is_ok());
        let private = SocketAddr::new(local, 6881);
        assert!(DiscoveryConfig::new(local, &[private]).is_err());
        assert!(DiscoveryConfig::new(V4.into(), &[public, private]).is_err());
    }
    for invalid in [
        "0.0.0.0",
        "127.0.0.1",
        "::ffff:100.64.0.1",
        "169.254.1.1",
        "192.0.2.1",
        "::ffff:10.0.0.1",
        "fc00::1",
    ] {
        let local: IpAddr = invalid.parse().expect("invalid interface");
        let node = if local.is_ipv4() {
            public
        } else {
            SocketAddr::new(V6.into(), 6881)
        };
        assert!(DiscoveryConfig::new(local, &[node]).is_err());
    }
}

#[test]
fn pending_ipv4_is_a_live_permission_without_a_udp_observation() {
    let config = DiscoveryConfig::pending();
    assert!(config.supports(None, false));
    assert_eq!(config.family_status(false), None);
    let admission = config.open(None, false, [1; 20]).expect("admit");
    assert_eq!(admission.len(), 1);
    assert_eq!(admission[0].health(), DhtStatus::Waiting);
    let early = config.clone();
    assert_eq!(early.family_status(false), Some(DhtStatus::Waiting));
    let local = Ipv4Addr::new(100, 64, 0, 1);
    let bad = std::net::SocketAddrV4::new(local, 6881);
    assert_eq!(
        early.update(&[(local.into(), &[bad.into()])]),
        Err(DriverError::Invalid)
    );
    assert_eq!(
        early.update(&[(local.into(), &[])]),
        Err(DriverError::Invalid)
    );
    assert_eq!(admission[0].health(), DhtStatus::Waiting);
    assert_eq!(early.update(&[]), Ok(()));
    assert!(admission[0].poll().expect("no addresses").is_empty());
    for permit in admission {
        permit.close().expect("withdraw pending");
    }
    assert_eq!(early.family_status(false), None);
}

#[test]
fn the_same_pending_config_obeys_individual_family_grants_and_a_combined_limit() {
    let config = DiscoveryConfig::pending();
    let a = config.open(None, false, [1; 20]).expect("IPv4 only");
    assert_eq!(a.len(), 1);
    assert_eq!(config.family_status(true), None);
    let b = config.open(None, true, [2; 20]).expect("outbound dual");
    assert_eq!(b.len(), 2);
    let only = ListenerConfig::new_ipv6(V6, NonZeroU32::MIN, 5001).expect("pinned v6");
    let c = config.open(Some(&only), true, [3; 20]).expect("only v6");
    assert_eq!(c.len(), 1);
    assert_eq!(config.family_status(true), Some(DhtStatus::Waiting));
    drop(b);
    drop(a);
    assert_eq!(config.family_status(false), None);
    assert_eq!(config.family_status(true), Some(DhtStatus::Waiting));
    drop(c);
    let v4: Vec<_> = (1100..1116)
        .map(|p| SocketAddr::new(V4.into(), p))
        .collect();
    let v6 = [SocketAddr::new(V6.into(), 6881)];
    for invalid in [
        [(V4.into(), v4.as_slice()), (V6.into(), v6.as_slice())],
        [(V4.into(), &v4[..1]), (V4.into(), &v4[1..2])],
        [(V4.into(), &v4[..1]), (V6.into(), &v4[1..2])],
    ] {
        assert_eq!(config.update(&invalid), Err(DriverError::Invalid));
    }
    config
        .update(&[(V4.into(), &v4[..15]), (V6.into(), &v6)])
        .expect("sixteen");
    assert_eq!(config.family_status(true), None);
    assert_eq!(config.family_status(false), None);
    config.update(&[]).expect("clear");
}
