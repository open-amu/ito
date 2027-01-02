//! No test selects a local interface. Synthetic rows expose ambiguous
//! ownership and late route changes without opening a socket.

mod mapping;

use ito_libtorrent::ListenerConfig;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    num::NonZeroU32,
};

const FIRST: NonZeroU32 = NonZeroU32::MIN;
const SECOND: NonZeroU32 = NonZeroU32::new(2).expect("second interface");
const PORT: u16 = 49153;
const V4: Ipv4Addr = Ipv4Addr::new(11, 0, 0, 1);
const V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 1);
const PRIVATE: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 2);
const ON_LINK4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
const ON_LINK6: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);

fn without_mapping(
    addresses: impl IntoIterator<Item = (NonZeroU32, IpAddr, bool), IntoIter: Clone>,
    routes: impl IntoIterator<Item = (NonZeroU32, IpAddr)>,
    port: u16,
    ipv6: bool,
) -> Option<ListenerConfig> {
    let rows = addresses
        .into_iter()
        .map(|(index, ip, up)| (index, ip, 0, up));
    super::from_rows(rows, routes, port, ipv6, false)
}

#[test]
fn one_interface_without_a_default_uses_the_lowest_address_of_each_allowed_family() {
    let rows = [
        (FIRST, PRIVATE.into(), true),
        (FIRST, Ipv6Addr::from_bits(V6.to_bits() + 1).into(), true),
        (SECOND, Ipv4Addr::LOCALHOST.into(), true),
        (SECOND, V4.into(), false),
        (FIRST, V6.into(), true),
        (FIRST, V4.into(), true),
    ];
    let expected = ListenerConfig::new(V4, FIRST, PORT).expect("IPv4");
    assert_eq!(
        without_mapping(rows, [], PORT, false),
        Some(expected.clone())
    );
    let both = expected.with_ipv6(V6).expect("same interface");
    assert_eq!(without_mapping(rows, [], PORT, true), Some(both.clone()));
    assert_eq!(
        without_mapping(rows.into_iter().rev(), [], PORT, true),
        Some(both)
    );
}

#[test]
fn an_on_link_default_wins_without_combining_interfaces_or_granting_a_mapping() {
    let rows = [(FIRST, V6.into(), true), (SECOND, PRIVATE.into(), true)];
    assert_eq!(without_mapping(rows, [], PORT, true), None);
    let v4 = ListenerConfig::new(PRIVATE, SECOND, PORT).expect("private");
    let v6 = ListenerConfig::new_ipv6(V6, FIRST, PORT).expect("v6 only");
    assert_eq!(
        without_mapping(rows, [(SECOND, ON_LINK4)], PORT, true),
        Some(v4)
    );
    assert_eq!(
        without_mapping(rows, [(FIRST, ON_LINK6)], PORT, true),
        Some(v6)
    );
    assert_eq!(
        without_mapping(rows, [(FIRST, ON_LINK6), (SECOND, ON_LINK4)], PORT, true),
        None
    );
}

#[test]
fn dual_stack_requires_one_default_interface_and_allows_several_routes_on_it() {
    let rows = [
        (FIRST, V4.into(), true),
        (SECOND, PRIVATE.into(), true),
        (SECOND, V6.into(), true),
        (SECOND, PRIVATE.into(), true),
    ];
    let via = (SECOND, IpAddr::from([192, 168, 1, 1]));
    let v4 = ListenerConfig::new(PRIVATE, SECOND, PORT).expect("private");
    let both = v4.clone().with_ipv6(V6).expect("same interface");
    assert_eq!(
        without_mapping(
            rows,
            [via, (SECOND, ON_LINK4), (SECOND, ON_LINK6)],
            PORT,
            true
        ),
        Some(both)
    );
    assert_eq!(
        without_mapping(rows, [via, (FIRST, ON_LINK6)], PORT, false),
        Some(v4)
    );
    assert_eq!(
        without_mapping(rows, [via, (FIRST, ON_LINK4)], PORT, true),
        None
    );
}

#[test]
fn a_default_with_a_lost_address_cannot_move_the_listener_to_an_unrelated_link() {
    let rows = [(FIRST, V4.into(), false), (SECOND, PRIVATE.into(), true)];
    assert_eq!(
        without_mapping(rows, [(FIRST, ON_LINK4)], PORT, false),
        None
    );
    assert_eq!(
        without_mapping(rows, [(SECOND, ON_LINK6)], PORT, true),
        None
    );
    assert_eq!(without_mapping([], [(FIRST, ON_LINK4)], PORT, true), None);
}

#[test]
fn a_lost_family_cannot_join_a_valid_default_for_the_other_family() {
    let routes = [(FIRST, ON_LINK4), (SECOND, ON_LINK6)];
    let rows = [
        (FIRST, V4.into(), false),
        (SECOND, PRIVATE.into(), true),
        (SECOND, V6.into(), true),
    ];
    let only_v6 = ListenerConfig::new_ipv6(V6, SECOND, PORT).expect("live IPv6");
    assert_eq!(without_mapping(rows, routes, PORT, true), Some(only_v6));
    assert_eq!(without_mapping(rows, routes, PORT, false), None);
    let rows = [(FIRST, V4.into(), true), (SECOND, V6.into(), false)];
    let only_v4 = ListenerConfig::new(V4, FIRST, PORT).expect("live IPv4");
    assert_eq!(without_mapping(rows, routes, PORT, true), Some(only_v4));
}

#[test]
fn an_address_with_multiple_active_owners_is_unsafe_even_with_a_unique_default() {
    for (ip, gateway) in [(IpAddr::V4(V4), ON_LINK4), (IpAddr::V6(V6), ON_LINK6)] {
        let rows = [(FIRST, ip, true), (SECOND, ip, true)];
        assert_eq!(without_mapping(rows, [(FIRST, gateway)], PORT, true), None);
        assert_eq!(
            without_mapping(rows.into_iter().rev(), [(SECOND, gateway)], PORT, true),
            None
        );
    }
}

#[test]
fn an_invalid_port_or_unusable_address_cannot_become_a_listener() {
    for ip in [
        "0.0.0.0",
        "127.0.0.1",
        "169.254.1.2",
        "100.64.0.1",
        "192.0.2.1",
        "224.0.0.1",
        "::",
        "::1",
        "fe80::1",
        "fd00::1",
        "ff02::1",
        "2001:db8::1",
        "::ffff:11.0.0.1",
    ] {
        let address = ip.parse().expect("numeric");
        assert_eq!(
            without_mapping([(FIRST, address, true)], [], PORT, true),
            None
        );
    }
    assert_eq!(
        without_mapping([(FIRST, V6.into(), true)], [], PORT, false),
        None
    );
    for port in [0, 1023] {
        assert_eq!(
            without_mapping([(FIRST, V4.into(), true)], [], port, true),
            None
        );
    }
}

#[test]
fn full_tables_do_not_hide_a_contradiction_in_the_last_row() {
    let rows = || {
        (0..4095).map(|offset| {
            (
                FIRST,
                Ipv4Addr::from_bits(V4.to_bits() + offset).into(),
                true,
            )
        })
    };
    let defaults = || std::iter::repeat_n((FIRST, ON_LINK4), 4095);
    assert_eq!(
        without_mapping(
            rows().chain([(SECOND, PRIVATE.into(), true)]),
            defaults().chain([(FIRST, ON_LINK4)]),
            PORT,
            false
        ),
        Some(ListenerConfig::new(V4, FIRST, PORT).expect("smallest"))
    );
    assert_eq!(
        without_mapping(
            rows().chain([(SECOND, V4.into(), true)]),
            defaults(),
            PORT,
            false
        ),
        None
    );
    assert_eq!(
        without_mapping(
            rows().chain([(SECOND, PRIVATE.into(), true)]),
            defaults().chain([(SECOND, ON_LINK4)]),
            PORT,
            false
        ),
        None
    );
}
