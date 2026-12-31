//! Synthetic Darwin records exercise both families without printing live
//! addresses or making the test depend on a particular host configuration.

use crate::{MAX_BYTES, MAX_RECORDS, NetworkSurvey};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const UP: i32 = 1;
const GATEWAY: i32 = 2;

#[cfg(target_os = "macos")]
#[test]
fn the_system_dump_is_bounded_even_without_a_default_route() {
    let mut survey = NetworkSurvey::default();
    super::routes(&mut survey).expect("Darwin routing table");
    assert!(survey.routes().len() <= MAX_RECORDS);
}

fn v4(bytes: [u8; 4]) -> Vec<u8> {
    let mut address = vec![0; 16];
    address[..2].copy_from_slice(&[16, 2]);
    address[4..8].copy_from_slice(&bytes);
    address
}

fn v6(bytes: [u8; 16]) -> Vec<u8> {
    let mut address = vec![0; 28];
    address[..2].copy_from_slice(&[28, 30]);
    address[8..24].copy_from_slice(&bytes);
    address
}

fn record(index: u16, flags: i32, dst: &[u8], gateway: &[u8], mask: &[u8]) -> Vec<u8> {
    let mut message = vec![0; 92];
    message[2..4].copy_from_slice(&[5, 4]);
    message[4..6].copy_from_slice(&index.to_ne_bytes());
    message[8..12].copy_from_slice(&flags.to_ne_bytes());
    for (position, address) in [dst, gateway, mask].into_iter().enumerate() {
        if !address.is_empty() {
            message[12] |= 1 << position;
            message.extend(address);
            message.resize(message.len().next_multiple_of(4), 0);
        }
    }
    let len = message.len() as u16;
    message[..2].copy_from_slice(&len.to_ne_bytes());
    message
}

fn default_v4() -> Vec<u8> {
    record(7, UP | GATEWAY, &v4([0; 4]), &v4([192, 0, 2, 1]), &[0])
}

fn read(input: &[u8]) -> io::Result<NetworkSurvey> {
    let mut survey = NetworkSurvey::default();
    super::sample(&mut survey, |output| {
        if let Some(bytes) = output {
            bytes.copy_from_slice(input);
        }
        Ok(input.len())
    })?;
    Ok(survey)
}

#[test]
fn scoped_gateways_and_on_link_defaults_retain_their_interface_and_family() {
    let unspecified = v6([0; 16]);
    let hop = v6(Ipv6Addr::new(0xfe80, 9, 0, 0, 0, 0, 0, 1).octets());
    let link = [7, 18, 11, 0, 0, 0, 0];
    let bytes = [
        default_v4(),
        record(9, UP | GATEWAY | 0x1000000, &unspecified, &hop, &[0]),
        record(10, UP, &v4([0; 4]), &[], &[4, 0, 0, 0]),
        record(11, UP, &unspecified, &link, &unspecified),
    ]
    .concat();
    let survey = read(&bytes).expect("supported Darwin records");
    let entries = survey.routes();
    assert_eq!(entries.len(), 4);
    for (index, gateway) in [
        (7, IpAddr::from([192, 0, 2, 1])),
        (9, Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1).into()),
        (10, Ipv4Addr::UNSPECIFIED.into()),
        (11, Ipv6Addr::UNSPECIFIED.into()),
    ] {
        assert!(
            entries
                .iter()
                .any(|r| r.index().get() == index && r.gateway() == gateway)
        );
    }
}

#[test]
fn an_ipv6_scope_cannot_move_a_link_local_gateway_to_another_interface() {
    let dst = v6([0; 16]);
    let mut hop = v6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1).octets());
    hop[24..].copy_from_slice(&9_u32.to_ne_bytes());
    let route = |index, gateway: &[u8]| record(index, UP | GATEWAY, &dst, gateway, &[0]);
    assert_eq!(
        read(&route(9, &hop))
            .expect("matching scope")
            .routes()
            .len(),
        1
    );
    assert!(read(&route(7, &hop)).is_err(), "foreign explicit scope");
    hop[10..12].copy_from_slice(&7_u16.to_be_bytes());
    assert!(read(&route(9, &hop)).is_err(), "foreign embedded scope");
}

#[test]
fn only_masks_of_the_destination_family_can_prove_a_default() {
    let dst = v4([0; 4]);
    for mask in [v6([0; 16]), vec![1], vec![4, 30, 0, 0]] {
        let bytes = record(3, UP, &dst, &[], &mask);
        assert!(read(&bytes).is_err(), "unexpected default mask");
    }
}

#[test]
fn a_zero_destination_does_not_imply_a_usable_default() {
    let dst = v4([0; 4]);
    let mut records = vec![
        record(1, UP, &dst, &[], &[5, 0, 0, 0, 128]),
        record(1, UP, &v6([0; 16]), &[], &[9, 0, 0, 0, 0, 0, 0, 0, 128]),
        record(1, UP, &v4([192, 0, 2, 0]), &[], &[0]),
        record(1, UP, &dst, &[], &[]),
    ];
    for flags in [
        0,
        UP | 4,
        UP | 8,
        UP | 0x1000,
        UP | 0x2000000,
        UP | 0x20000000,
    ] {
        records.push(record(1, flags, &dst, &[], &[0]));
    }
    assert!(
        read(&records.concat())
            .expect("valid dump")
            .routes()
            .is_empty()
    );
}

#[test]
fn truncation_unknown_layout_and_extra_records_do_not_publish_a_prefix() {
    let good = default_v4();
    for cut in 1..good.len() {
        assert!(read(&good[..cut]).is_err());
    }
    for (offset, value) in [
        (0, 0),
        (0, 91),
        (2, 4),
        (3, 20),
        (4, 0),
        (13, 1),
        (24, 1),
        (92, 255),
        (108, 8),
        (109, 30),
        (124, 5),
    ] {
        let mut bad = good.clone();
        bad[offset] = value;
        let bytes = [good.clone(), bad].concat();
        let mut survey = NetworkSurvey::default();
        let result = super::sample(&mut survey, |output| {
            if let Some(dst) = output {
                dst.copy_from_slice(&bytes);
            }
            Ok(bytes.len())
        });
        assert!(
            result.is_err() && survey.routes().is_empty(),
            "field {offset}"
        );
    }
    let other = record(1, UP, &v4([10, 0, 0, 0]), &[], &[5, 0, 0, 0, 255]);
    assert!(
        read(&other.repeat(MAX_RECORDS))
            .expect("capacity")
            .routes()
            .is_empty()
    );
    assert!(read(&other.repeat(MAX_RECORDS + 1)).is_err());
}

#[test]
fn a_growing_dump_restarts_at_most_once_and_never_publishes_the_short_copy() {
    for failures in [1, 2] {
        let mut survey = NetworkSurvey::default();
        let mut copies = 0;
        let mut sizes = 0;
        let result = super::sample(&mut survey, |output| {
            let mut bytes = default_v4();
            if let Some(dst) = output {
                copies += 1;
                if copies == 2 {
                    bytes[4] = 9;
                }
                dst[..bytes.len()].copy_from_slice(&bytes);
                if copies <= failures {
                    return Err(io::Error::from_raw_os_error(libc::ENOMEM));
                }
                return Ok(bytes.len());
            }
            sizes += 1;
            Ok(bytes.len() * sizes)
        });
        assert_eq!((sizes, copies), (2, 2));
        if failures == 2 {
            assert!(result.is_err() && survey.routes().is_empty());
        } else {
            result.expect("stable second copy");
            assert_eq!(survey.routes().len(), 1);
            assert_eq!(survey.routes()[0].index().get(), 9);
        }
    }
}

#[test]
fn the_byte_limit_applies_to_both_the_estimate_and_the_returned_count() {
    for size in [0, MAX_BYTES, MAX_BYTES + 1, usize::MAX] {
        let mut survey = NetworkSurvey::default();
        let mut calls = 0;
        let result = super::sample(&mut survey, |output| {
            calls += 1;
            Ok(output.map_or(size, |_| MAX_BYTES + 1))
        });
        assert_eq!(calls, if size == MAX_BYTES { 2 } else { 1 });
        assert_eq!(result.is_ok(), size == 0);
        assert!(survey.routes().is_empty());
    }
    let mut calls = 0;
    let result = super::sample(&mut NetworkSurvey::default(), |_| {
        calls += 1;
        Err(ErrorKind::PermissionDenied.into())
    });
    assert_eq!(calls, 1);
    assert_eq!(
        result.expect_err("system denied").kind(),
        ErrorKind::PermissionDenied
    );
}
