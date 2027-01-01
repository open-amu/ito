//! Only the current IPv4 default and the selected assignment can
//! authorize a NAT-PMP target. Refusing it must preserve the listener.

use super::super::from_rows;
use super::{
    FIRST, IpAddr, Ipv4Addr, ListenerConfig, NonZeroU32, ON_LINK4, ON_LINK6, PORT, PRIVATE, SECOND,
    V4, V6,
};

const GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 1);
const VIA: (NonZeroU32, IpAddr) = (FIRST, IpAddr::V4(GATEWAY));
const HOST: (NonZeroU32, IpAddr, u8, bool) = (FIRST, IpAddr::V4(PRIVATE), 24, true);
const SECOND_GATEWAY: (NonZeroU32, IpAddr) = (FIRST, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 3)));

fn plain() -> ListenerConfig {
    ListenerConfig::new(PRIVATE, FIRST, PORT).expect("IPv4")
}

#[test]
fn one_observed_gateway_on_the_selected_link_allows_mapping_without_local_discovery() {
    let expected = plain().with_mapping(GATEWAY).expect("observed gateway");
    let selected = from_rows([HOST], [VIA], PORT, false, true).expect("listener");
    assert!(selected.mapping_enabled());
    assert_eq!(selected.prefix(), None);
    assert_eq!(selected, expected);
    assert_eq!(from_rows([HOST], [VIA], PORT, false, false), Some(plain()));
}

#[test]
fn duplicate_observations_preserve_the_gateway_and_the_second_listener() {
    let expected = plain()
        .with_ipv6(V6)
        .expect("same link")
        .with_mapping(GATEWAY)
        .expect("gateway");
    let rows = [HOST, (FIRST, V6.into(), 64, true), HOST];
    let routes = [VIA, (FIRST, ON_LINK6), VIA];
    assert_eq!(from_rows(rows, routes, PORT, true, true), Some(expected));
}

#[test]
fn a_missing_or_ambiguous_default_only_disables_mapping() {
    assert_eq!(from_rows([HOST], [], PORT, false, true), Some(plain()));
    for other in [SECOND_GATEWAY, (FIRST, ON_LINK4)] {
        for routes in [[VIA, other], [other, VIA], [other, (FIRST, ON_LINK4)]] {
            assert_eq!(from_rows([HOST], routes, PORT, false, true), Some(plain()));
        }
    }
    let v6 = (FIRST, V6.into(), 64, true);
    assert_eq!(
        from_rows([v6], [VIA, (FIRST, ON_LINK6)], PORT, true, true),
        Some(ListenerConfig::new_ipv6(V6, FIRST, PORT).expect("IPv6"))
    );
    assert_eq!(
        from_rows([HOST, v6], [(FIRST, ON_LINK6)], PORT, true, true),
        Some(plain().with_ipv6(V6).expect("dual"))
    );
    assert_eq!(
        from_rows(
            [HOST, v6],
            [(SECOND, VIA.1), (FIRST, ON_LINK6)],
            PORT,
            true,
            true
        ),
        Some(ListenerConfig::new_ipv6(V6, FIRST, PORT).expect("IPv6"))
    );
}

#[test]
fn both_addresses_must_be_usable_hosts_in_the_observed_subnet() {
    for (local, prefix, router) in [
        ([192, 168, 1, 2], 0, [192, 168, 1, 1]),
        ([192, 168, 1, 2], 31, [192, 168, 1, 3]),
        ([192, 168, 1, 2], 32, [192, 168, 1, 1]),
        ([192, 168, 1, 2], 24, [192, 168, 1, 2]),
        ([192, 168, 1, 2], 24, [192, 168, 0, 1]),
        ([192, 168, 1, 2], 25, [192, 168, 1, 129]),
        ([192, 168, 1, 2], 25, [192, 168, 1, 127]),
        ([192, 168, 1, 130], 25, [192, 168, 1, 128]),
        ([192, 168, 1, 0], 24, [192, 168, 1, 1]),
        ([192, 168, 1, 255], 24, [192, 168, 1, 1]),
        ([11, 0, 0, 1], 24, [11, 0, 0, 2]),
    ] {
        let rows = [(FIRST, IpAddr::from(local), prefix, true)];
        let via = (FIRST, IpAddr::from(router));
        assert_eq!(
            from_rows(rows, [via], PORT, false, true),
            Some(ListenerConfig::new(local.into(), FIRST, PORT).expect("listener"))
        );
    }
    for prefix in [23, 25, 30] {
        let rows = [(FIRST, PRIVATE.into(), prefix, true)];
        assert_eq!(
            from_rows(rows, [VIA], PORT, false, true),
            Some(plain().with_mapping(GATEWAY).expect("gateway"))
        );
    }
}

#[test]
fn mapping_cannot_change_the_listener_to_reach_a_gateway() {
    let rows = [HOST, (FIRST, V4.into(), 24, true)];
    let expected = ListenerConfig::new(V4, FIRST, PORT).expect("lowest eligible address");
    assert_eq!(from_rows(rows, [VIA], PORT, false, true), Some(expected));
}

#[test]
fn contradictory_prefixes_and_overlapping_interfaces_exclude_the_gateway() {
    for extra in [
        (FIRST, PRIVATE.into(), 25, true),
        (FIRST, SECOND_GATEWAY.1, 25, true),
        (FIRST, GATEWAY.into(), 24, true),
        (SECOND, GATEWAY.into(), 32, true),
        // A local alias may be ineligible as a source (e.g. SkipAsSource).
        (FIRST, GATEWAY.into(), 24, false),
        (SECOND, GATEWAY.into(), 32, false),
        (SECOND, SECOND_GATEWAY.1, 24, true),
        (SECOND, IpAddr::from([192, 168, 2, 9]), 16, true),
    ] {
        let candidates = [HOST, extra];
        let listener = from_rows(candidates, [VIA], PORT, false, false).expect("no mapping");
        for rows in [candidates, [extra, HOST]] {
            assert_eq!(
                from_rows(rows, [VIA], PORT, false, true),
                Some(listener.clone())
            );
        }
    }
    let rows = [
        HOST,
        (SECOND, SECOND_GATEWAY.1, 24, false),
        (SECOND, IpAddr::from([192, 168, 2, 9]), 24, true),
    ];
    assert_eq!(
        from_rows(rows, [VIA], PORT, false, true),
        Some(plain().with_mapping(GATEWAY).expect("only one link"))
    );
}

#[test]
fn a_late_contradiction_at_the_survey_limit_prevents_mapping() {
    let rows = std::iter::repeat_n(HOST, 4095);
    let defaults = std::iter::repeat_n(VIA, 4095);
    let ambiguous = (FIRST, PRIVATE.into(), 25, true);
    assert_eq!(
        from_rows(
            rows.clone().chain([ambiguous]),
            defaults.clone(),
            PORT,
            false,
            true
        ),
        Some(plain())
    );
    assert_eq!(
        from_rows(rows, defaults.chain([SECOND_GATEWAY]), PORT, false, true),
        Some(plain())
    );
}
