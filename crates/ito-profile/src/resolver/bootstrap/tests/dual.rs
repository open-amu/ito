//! A disabled family cannot run even a local route probe. A literal
//! cannot cause an application resolver miss to fall back to system DNS.

use super::*;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

const SIX: &str = "[2001:4860:1::2]:6881";

#[test]
fn a_full_dual_list_reserves_both_families_without_changing_the_survivor() {
    use crate::resolver::{Cache, Lookups, Record, lookup, publish};
    use ito_libtorrent::MAX_DHT_BOOTSTRAP;

    let now = Instant::now();
    let mut lookups = Lookups::default();
    lookups.query = Arc::new(|_| panic!("answers are cached"));
    let cache = Cache::new(lookups);
    let names = (1..=MAX_DHT_BOOTSTRAP)
        .map(|i| {
            let name = format!("n{i}.invalid");
            publish(
                &cache.answers,
                Record {
                    name: format!("{name}.").into(),
                    completed: now,
                    retry_ipv4: false,
                    reply: lookup::addresses([
                        SocketAddr::from((Ipv4Addr::new(11, 0, 0, i as u8), 0)),
                        SocketAddr::from((
                            Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, i as u16),
                            0,
                        )),
                    ]),
                },
                now,
            );
            format!("{name}:6881")
        })
        .collect::<Vec<_>>();
    let nodes =
        Bootstrap::new(&names.iter().map(String::as_str).collect::<Vec<_>>()).expect("names");
    let dns = BootstrapDns::System(cache.bootstrap());
    let v4 = Probe::new(false, nodes.clone(), dns.clone());
    let v6 = Probe::new(true, nodes, dns);
    let four = v4
        .resolve_with(now, || true, |_| Some(LOCAL.into()))
        .expect("v4");
    assert_eq!(four.nodes(false).len(), MAX_DHT_BOOTSTRAP);
    let last = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, MAX_DHT_BOOTSTRAP as u16);
    let probe = |peer: SocketAddr| (peer.ip() == last).then_some(peer.ip());
    for _ in 0..2 {
        let six = v6.resolve_with(now, || true, probe).expect("v6");
        assert!(six.nodes(true).iter().all(SocketAddr::is_ipv6));
        assert!(six.nodes(true).iter().any(|peer| peer.ip() == six.local()));
        assert_eq!(
            four.nodes(true).len() + six.nodes(true).len(),
            MAX_DHT_BOOTSTRAP
        );
        v6.invalidate(&six);
        assert!(v4.current(&four));
        assert!(four.nodes(true).iter().all(SocketAddr::is_ipv4));
    }
}

#[test]
fn an_absent_family_never_polls_an_unrelated_custom_resolver() {
    for (ipv6, input) in [(true, vec![ONE, "11.0.0.1:6881"]), (false, vec![SIX])] {
        let probe = Probe::new(
            ipv6,
            Bootstrap::new(&input).expect("input"),
            cache(|_, _| panic!("unsupported")),
        );
        assert!(
            probe
                .resolve_with(
                    Instant::now(),
                    || panic!("no possible grant"),
                    |_| panic!("no route")
                )
                .is_none()
        );
    }
}

#[test]
fn a_numeric_six_route_does_not_require_any_ipv4_or_dns_access() {
    let nodes = Bootstrap::new(&[ONE, SIX]).expect("IPv6");
    let probe = Probe::new(true, nodes, cache(|_, _| panic!("IPv4 cache")));
    let start = Instant::now();
    assert!(
        probe
            .resolve_with(start, || false, |_| panic!("inactive"))
            .is_none()
    );
    let peer = SIX.parse::<SocketAddr>().expect("public peer");
    let local = "2001:4860:1::1".parse::<IpAddr>().expect("local");
    let route = probe
        .resolve_with(
            start,
            || true,
            |target| {
                assert_eq!(target, peer);
                Some(local)
            },
        )
        .expect("IPv6 only");
    assert_eq!(route.local(), local);
    assert_eq!(route.nodes(true), [peer]);
    probe.invalidate(&route);
    assert!(!probe.current(&route));
}

#[test]
fn a_probe_must_match_the_family_and_a_global_ipv6_source() {
    let nodes = Bootstrap::new(&[SIX, "11.0.0.1:6881"]).expect("both");
    let no_names = cache(|_, _| panic!("literal"));
    let v6 = Probe::new(true, nodes.clone(), no_names.clone());
    let v4 = Probe::new(false, nodes, no_names);
    let mut now = Instant::now();
    for ip in [
        IpAddr::V4(LOCAL),
        Ipv6Addr::LOCALHOST.into(),
        PEER.to_ipv6_mapped().into(),
        "fc00::2".parse().expect("local"),
    ] {
        assert!(
            v6.resolve_with(
                now,
                || true,
                |peer| {
                    assert!(peer.is_ipv6());
                    Some(ip)
                }
            )
            .is_none()
        );
        now += Duration::from_secs(1);
    }
    let local = "2001:4860:1::1".parse::<IpAddr>().expect("global");
    assert!(
        v4.resolve_with(
            now,
            || true,
            |peer| {
                assert!(peer.is_ipv4());
                Some(local)
            }
        )
        .is_none()
    );
}
