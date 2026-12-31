//! Use real Windows row layouts to exercise the same decoder on every
//! host without assuming anything about the machine's network settings.

use super::{Interfaces, count};
use crate::{MAX_BYTES, MAX_RECORDS, NetworkSurvey};
use std::{io, net::IpAddr};
use windows_sys::Win32::{
    NetworkManagement::{
        IpHelper::{MIB_IF_ROW2, MIB_IPFORWARD_ROW2 as Route, MIB_UNICASTIPADDRESS_ROW as Address},
        Ndis::{IfOperStatusDown, IfOperStatusUp, NET_LUID_LH},
    },
    Networking::WinSock::{
        AF_INET, AF_INET6, IpDadStateDuplicate, IpDadStatePreferred, IpDadStateTentative,
        SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET,
    },
};

fn raw(ip: &str) -> SOCKADDR_INET {
    match ip.parse::<IpAddr>().expect("fixture") {
        IpAddr::V4(ip) => {
            let mut socket = SOCKADDR_IN {
                sin_family: AF_INET,
                ..Default::default()
            };
            socket.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
            SOCKADDR_INET { Ipv4: socket }
        }
        IpAddr::V6(ip) => {
            let mut socket = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                ..Default::default()
            };
            socket.sin6_addr.u.Byte = ip.octets();
            SOCKADDR_INET { Ipv6: socket }
        }
    }
}

fn address(index: u32, ip: &str, prefix: u8) -> Address {
    Address {
        Address: raw(ip),
        InterfaceIndex: index,
        InterfaceLuid: NET_LUID_LH { Value: 10 },
        OnLinkPrefixLength: prefix,
        DadState: IpDadStatePreferred,
        ValidLifetime: 30,
        PreferredLifetime: 30,
        ..Default::default()
    }
}

fn route(index: u32, destination: &str, next: &str) -> Route {
    let mut row = Route {
        InterfaceIndex: index,
        InterfaceLuid: NET_LUID_LH { Value: 10 },
        NextHop: raw(next),
        ValidLifetime: 60,
        ..Default::default()
    };
    row.DestinationPrefix.Prefix = raw(destination);
    row
}

fn lookup(index: u32) -> io::Result<MIB_IF_ROW2> {
    Ok(MIB_IF_ROW2 {
        InterfaceIndex: index,
        InterfaceLuid: NET_LUID_LH { Value: 10 },
        OperStatus: if index == 4 {
            IfOperStatusDown
        } else {
            IfOperStatusUp
        },
        ..Default::default()
    })
}

#[test]
fn each_family_keeps_its_index_prefix_and_default_next_hop() {
    let mut survey = NetworkSurvey::default();
    let mut links = Interfaces::default();
    for row in [address(4, "192.0.2.130", 25), address(6, "2001:db8::7", 64)] {
        links.address(&mut survey, &row, lookup).expect("address");
    }
    for row in [route(4, "0.0.0.0", "192.0.2.129"), route(6, "::", "::")] {
        links
            .route(&mut survey, &row, |_| panic!("cached"))
            .expect("route");
    }
    assert_eq!(survey.addresses().len(), 2);
    assert_eq!(survey.routes().len(), 2);
    for (index, ip, prefix, up, gateway) in [
        (4, "192.0.2.130", 25, false, "192.0.2.129"),
        (6, "2001:db8::7", 64, true, "::"),
    ] {
        let addr = survey
            .addresses()
            .iter()
            .find(|a| a.index().get() == index)
            .expect("family");
        assert!(addr.address() == ip.parse::<IpAddr>().expect("fixture"));
        assert_eq!((addr.prefix(), addr.up()), (prefix, up));
        let hop = survey
            .routes()
            .iter()
            .find(|r| r.index().get() == index)
            .expect("route");
        assert!(hop.gateway() == gateway.parse::<IpAddr>().expect("fixture"));
    }
}

#[test]
fn nondefault_and_expired_routes_cannot_supply_a_gateway() {
    let mut survey = NetworkSurvey::default();
    let mut links = Interfaces::default();
    let mut specific = route(6, "2001:db8::", "fe80::1");
    specific.DestinationPrefix.PrefixLength = 32;
    let mut expired = route(6, "::", "fe80::1");
    expired.ValidLifetime = 0;
    for row in [specific, expired] {
        links.route(&mut survey, &row, lookup).expect("ignored");
    }
    assert!(survey.routes().is_empty());
    links
        .route(&mut survey, &route(6, "::", "fe80::1"), lookup)
        .expect("default");
    assert_eq!(survey.routes().len(), 1);
    assert_eq!(survey.routes()[0].index().get(), 6);
}

#[test]
fn link_local_zones_cannot_be_transferred_to_a_different_interface() {
    for (zone, valid) in [(0, true), (6, true), (7, false), (0x2000_0006, true)] {
        let mut survey = NetworkSurvey::default();
        let mut links = Interfaces::default();
        let mut v6 = SOCKADDR_IN6 {
            sin6_family: AF_INET6,
            ..Default::default()
        };
        v6.sin6_addr.u.Byte = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        v6.Anonymous.sin6_scope_id = zone;
        let mut gateway = route(6, "::", "::");
        gateway.NextHop = SOCKADDR_INET { Ipv6: v6 };
        assert_eq!(links.route(&mut survey, &gateway, lookup).is_ok(), valid);
        let mut addr = address(6, "fe80::1", 64);
        addr.ScopeId.Anonymous.Value = zone;
        assert_eq!(links.address(&mut survey, &addr, lookup).is_ok(), valid);
    }
}

#[test]
fn inconsistent_or_recycled_default_route_fails_the_survey() {
    let mut survey = NetworkSurvey::default();
    let mut links = Interfaces::default();
    let mut changed = route(6, "::", "fe80::1");
    changed.InterfaceLuid.Value = 20;
    links
        .address(&mut survey, &address(6, "2001:db8::7", 64), lookup)
        .expect("old owner");
    for row in [
        changed,
        route(6, "::", "192.0.2.1"),
        route(6, "2001:db8::", "::"),
        route(0, "::", "::"),
    ] {
        assert!(links.route(&mut survey, &row, lookup).is_err());
    }
    assert!(survey.routes().is_empty());
}

#[test]
fn only_valid_and_preferred_source_addresses_on_an_up_interface_are_up() {
    for mutate in [
        |a: &mut Address| a.DadState = IpDadStateTentative,
        |a: &mut Address| a.DadState = IpDadStateDuplicate,
        |a: &mut Address| a.SkipAsSource = true,
        |a: &mut Address| a.ValidLifetime = 0,
        |a: &mut Address| a.PreferredLifetime = 0,
    ] {
        let mut survey = NetworkSurvey::default();
        let mut addr = address(6, "2001:db8::1", 64);
        mutate(&mut addr);
        Interfaces::default()
            .address(&mut survey, &addr, lookup)
            .expect("known state");
        assert!(!survey.addresses()[0].up());
    }
}

#[test]
fn tables_fit_both_limits_before_reading_a_single_row() {
    assert_eq!(count::<Address>(0, 8).expect("empty"), 0);
    assert_eq!(
        count::<Route>(MAX_RECORDS as u32, 8).expect("limit"),
        MAX_RECORDS
    );
    assert!(count::<Address>(MAX_RECORDS as u32 + 1, 8).is_err());
    assert!(count::<Route>(u32::MAX, 8).is_err());
    assert!(count::<Route>(1, usize::MAX).is_err());
    assert_eq!(count::<u8>(1, MAX_BYTES - 1).expect("last byte"), 1);
    assert!(count::<u8>(1, MAX_BYTES).is_err());
}

#[test]
fn lookup_failures_and_invalid_assignments_cannot_fall_back_to_another_interface() {
    let mut survey = NetworkSurvey::default();
    let addr = address(6, "2001:db8::1", 64);
    for lookup in [
        |_: u32| Err(io::ErrorKind::NotFound.into()),
        |_: u32| lookup(7),
        |_: u32| {
            let mut row = lookup(6)?;
            row.InterfaceLuid.Value = 20;
            Ok(row)
        },
    ] {
        assert!(
            Interfaces::default()
                .address(&mut survey, &addr, lookup)
                .is_err()
        );
    }
    for bad in [
        Address {
            Address: SOCKADDR_INET::default(),
            ..addr
        },
        address(4, "192.0.2.9", 33),
        address(6, "2001:db8::1", 129),
    ] {
        assert!(
            Interfaces::default()
                .address(&mut survey, &bad, lookup)
                .is_err()
        );
    }
    assert!(survey.addresses().is_empty());
}

#[cfg(windows)]
#[test]
fn two_windows_queries_independently_own_and_release_their_tables() {
    for _ in 0..2 {
        let mut survey = NetworkSurvey::default();
        super::sample(&mut survey).expect("IP Helper tables");
        assert!(survey.addresses().iter().any(|a| a.address().is_loopback()));
    }
}

#[test]
fn empty_oversized_and_interrupted_tables_release_the_exact_pointer_once() {
    use std::mem::offset_of;
    use windows_sys::Win32::NetworkManagement::IpHelper::MIB_IPFORWARD_TABLE2 as Table;
    for (count, fail) in [(0, false), (1, false), (1, true), (u32::MAX, false)] {
        let mut table = Table {
            NumEntries: count,
            ..Default::default()
        };
        let ptr = &raw mut table;
        let mut released = 0;
        let mut visited = 0;
        // SAFETY: The Windows layout includes one initialized row. The
        // excessive count must be rejected before constructing a slice.
        #[expect(unsafe_code, reason = "exercise bounded Windows row ownership")]
        let result = unsafe {
            super::tables::visit(
                ptr,
                offset_of!(Table, Table),
                |original| {
                    assert!(original == ptr);
                    released += 1;
                },
                |_: &Route| {
                    visited += 1;
                    if fail {
                        Err(io::ErrorKind::Interrupted.into())
                    } else {
                        Ok(())
                    }
                },
            )
        };
        assert_eq!(released, 1);
        assert_eq!(visited, i32::from(count == 1));
        assert_eq!(result.is_err(), fail || count == u32::MAX);
    }
}
