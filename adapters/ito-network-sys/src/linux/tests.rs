//! Parse local tables without requiring a specific network on the host.

use super::*;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const V4: &[u8] = b"Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n\
test0 00000000 0101A8C0 0003 0 0 100 00000000 0 0 0\n\
test0 00000000 00000000 0001 0 0 100 00000080 0 0 0\n\
test0 00000000 0100A8C0 0201 0 0 100 00000000 0 0 0\n";
const V6: &[u8] = b"00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000000 00000000 00000000 00000003 test1\n\
00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200 lo\n";

fn lookup(name: &[u8]) -> io::Result<u32> {
    match name {
        b"test0" => Ok(5),
        b"test1" => Ok(8),
        _ => Err(io::ErrorKind::NotFound.into()),
    }
}

#[test]
fn only_live_catch_all_routes_report_a_next_hop_on_their_own_interface() {
    let mut sample = NetworkSurvey::default();
    collect(&mut sample, V4, false, lookup).expect("IPv4");
    collect(&mut sample, V6, true, lookup).expect("IPv6");
    let routes = sample.routes();
    assert_eq!(routes.len(), 2);
    assert_eq!(routes[0].index().get(), 5);
    assert!(routes[0].gateway() == IpAddr::V4(Ipv4Addr::from(0x0101_a8c0u32.to_ne_bytes())));
    assert_eq!(routes[1].index().get(), 8);
    assert!(routes[1].gateway() == IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)));
}

#[test]
fn a_changed_interface_missing_field_or_long_table_invalidates_the_sample() {
    let mut sample = NetworkSurvey::default();
    assert!(
        collect(&mut sample, V4, false, |_| Err(
            io::ErrorKind::NotFound.into()
        ))
        .is_err()
    );
    for bad in [
        &V4[..V4.len() - 1],
        b"Iface Destination Gateway\ntest0 00000000\n",
        b"not a route table\n",
        &vec![0; crate::MAX_BYTES + 1],
    ] {
        assert!(collect(&mut sample, bad, false, lookup).is_err());
    }
    assert!(
        collect(
            &mut sample,
            &V6.repeat(crate::MAX_RECORDS / 2 + 1)[..],
            true,
            lookup
        )
        .is_err()
    );
}

#[test]
fn an_on_link_default_does_not_invent_a_gateway() {
    let mut sample = NetworkSurvey::default();
    let row = b"Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\ntest0 00000000 00000000 0001 0 0 100 00000000 0 0 0\n";
    collect(&mut sample, &row[..], false, lookup).expect("on-link");
    assert_eq!(sample.routes().len(), 1);
    assert!(sample.routes()[0].gateway().is_unspecified());
}
