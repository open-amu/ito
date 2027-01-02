//! These rows own no OS resources. Neither test names nor addresses are
//! passed to the host, including on an incomplete sample.

use crate::{MAX_RECORDS, NetworkSurvey};
use std::{
    ffi::CStr,
    io,
    net::{IpAddr, Ipv6Addr},
    ptr,
};

fn v4(bytes: [u8; 4]) -> libc::sockaddr_in {
    libc::sockaddr_in {
        #[cfg(target_vendor = "apple")]
        sin_len: size_of::<libc::sockaddr_in>() as u8,
        sin_family: libc::AF_INET as _,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes(bytes),
        },
        sin_zero: [0; 8],
    }
}

fn v6(bytes: [u8; 16], scope: u32) -> libc::sockaddr_in6 {
    libc::sockaddr_in6 {
        #[cfg(target_vendor = "apple")]
        sin6_len: size_of::<libc::sockaddr_in6>() as u8,
        sin6_family: libc::AF_INET6 as _,
        sin6_port: 0,
        sin6_flowinfo: 0,
        sin6_addr: libc::in6_addr { s6_addr: bytes },
        sin6_scope_id: scope,
    }
}

fn row(name: &'static CStr) -> libc::ifaddrs {
    // SAFETY: This platform's ifaddrs contains only raw pointers and
    // unsigned flags. A null pointer is valid in every optional field.
    #[expect(unsafe_code, reason = "synthetic C list with absent optional fields")]
    let mut row: libc::ifaddrs = unsafe { std::mem::zeroed() };
    row.ifa_name = name.as_ptr().cast_mut();
    row
}

fn index(name: &CStr) -> u32 {
    if name == c"first" {
        7
    } else if name == c"second" {
        9
    } else {
        0
    }
}

#[test]
fn incomplete_or_truncated_route_names_cannot_resolve_a_different_owner() {
    for name in [&[][..], b"bad\0suffix", &[b'x'; libc::IF_NAMESIZE]] {
        assert_eq!(
            super::index(name).expect_err("bad name").kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn the_same_address_on_two_interfaces_preserves_both_owners_and_link_flags() {
    let local = v4([192, 0, 2, 33]);
    let mask = v4([255, 255, 254, 0]);
    let mut first = row(c"first");
    first.ifa_addr = (&raw const local).cast_mut().cast();
    first.ifa_netmask = (&raw const mask).cast_mut().cast();
    let mut second = first;
    second.ifa_name = c"second".as_ptr().cast_mut();
    second.ifa_flags = libc::IFF_UP as u32;
    first.ifa_next = &raw mut second;
    let mut sample = NetworkSurvey::default();
    // SAFETY: Both linked rows, names and full sockaddrs stay live through the call.
    #[expect(unsafe_code, reason = "borrow stack-backed list")]
    unsafe { super::collect(&mut sample, &first, index) }.expect("both records");
    assert_eq!(sample.addresses().len(), 2);
    for (address, (owner, up)) in sample.addresses().iter().zip([(7, false), (9, true)]) {
        assert_eq!(address.index().get(), owner);
        assert_eq!(address.up(), up);
        assert_eq!(address.prefix(), 23);
        assert!(address.address() == IpAddr::from([192, 0, 2, 33]));
    }
}

#[test]
fn ipv6_preserves_network_order_and_rejects_a_stale_scope_or_noncontiguous_mask() {
    let ip = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0x3412, 2);
    for (scope, trailing, accepted) in [(7, 0, true), (9, 0, false), (7, 1, false)] {
        let local = v6(ip.octets(), scope);
        let mask = v6(((u128::MAX << 55) | trailing).to_be_bytes(), 0);
        let mut record = row(c"first");
        record.ifa_addr = (&raw const local).cast_mut().cast();
        record.ifa_netmask = (&raw const mask).cast_mut().cast();
        let mut sample = NetworkSurvey::default();
        // SAFETY: All row pointers reference live synthetic fields of the advertised family.
        #[expect(unsafe_code, reason = "borrow scoped IPv6 record")]
        let result = unsafe { super::collect(&mut sample, &record, index) };
        if accepted {
            result.expect("IPv6");
            assert_eq!(sample.addresses().len(), 1);
            let address = &sample.addresses()[0];
            assert_eq!(address.prefix(), 73);
            assert!(address.address() == ip);
            assert_eq!(address.index().get(), 7);
        } else {
            assert!(result.is_err());
            assert!(sample.addresses().is_empty());
        }
    }
}

#[test]
fn missing_owner_missing_mask_mixed_families_and_holes_in_a_prefix_abort_the_sample() {
    let local = v4([10, 1, 2, 3]);
    let mask = v4([255, 255, 255, 0]);
    let hole = v4([255, 240, 1, 0]);
    let other = v6([255; 16], 0);
    let good = (&raw const mask).cast_mut().cast();
    for (name, netmask) in [
        (ptr::null_mut(), good),
        (c"lost".as_ptr().cast_mut(), good),
        (c"first".as_ptr().cast_mut(), ptr::null_mut()),
        (
            c"first".as_ptr().cast_mut(),
            (&raw const hole).cast_mut().cast(),
        ),
        (
            c"first".as_ptr().cast_mut(),
            (&raw const other).cast_mut().cast(),
        ),
    ] {
        let mut record = row(c"first");
        record.ifa_name = name;
        record.ifa_addr = (&raw const local).cast_mut().cast();
        record.ifa_netmask = netmask;
        let mut sample = NetworkSurvey::default();
        // SAFETY: The optional pointers are null or point to live C records of their own family.
        #[expect(unsafe_code, reason = "borrow malformed record")]
        let result = unsafe { super::collect(&mut sample, &record, index) };
        assert!(result.is_err());
        assert!(sample.addresses().is_empty());
    }
}

#[test]
fn records_without_addresses_are_skipped_but_still_spend_a_slot() {
    let mut rows = vec![row(c"unassigned"); MAX_RECORDS + 1];
    for i in 0..MAX_RECORDS {
        rows[i].ifa_next = &raw mut rows[i + 1];
    }
    let mut sample = NetworkSurvey::default();
    // SAFETY: No reallocation or mutation occurs during either traversal.
    #[expect(unsafe_code, reason = "borrow synthetic linked rows")]
    unsafe {
        super::collect(&mut sample, &rows[1], index).expect("at limit");
        let error = super::collect(&mut sample, &rows[0], index).expect_err("one too many");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
    assert!(sample.addresses().is_empty());
}

#[cfg(target_vendor = "apple")]
#[test]
fn darwin_short_masks_are_zero_extended_but_short_interface_addresses_are_invalid() {
    for (length, short_address, accepted) in [(7, false, true), (1, false, false), (7, true, false)]
    {
        let mut local = v4([192, 0, 2, 1]);
        if short_address {
            local.sin_len = 7;
        }
        let mut mask = v4([255, 255, 240, 255]);
        mask.sin_len = length;
        mask.sin_family = libc::AF_UNSPEC as _;
        let mut record = row(c"first");
        record.ifa_addr = (&raw mut local).cast();
        record.ifa_netmask = (&raw mut mask).cast();
        let mut sample = NetworkSurvey::default();
        // SAFETY: Both stack objects hold at least the reported byte count.
        #[expect(unsafe_code, reason = "borrow truncated Darwin fields")]
        let result = unsafe { super::collect(&mut sample, &record, index) };
        if accepted {
            result.expect("compact mask");
            assert_eq!(sample.addresses()[0].prefix(), 20);
        } else {
            assert!(result.is_err());
            assert!(sample.addresses().is_empty());
        }
    }
}

#[cfg(target_vendor = "apple")]
#[test]
fn compact_ipv6_masks_and_embedded_zones_do_not_change_the_record_owner() {
    for (zone, length, expected) in [(7, 15, Some(56)), (7, 0, Some(0)), (9, 15, None)] {
        let ip = Ipv6Addr::new(0xfe80, zone, 0, 0, 0, 0, 0, 1);
        let local = v6(ip.octets(), 7);
        let mut mask = v6([255; 16], 0);
        mask.sin6_len = length;
        mask.sin6_family = libc::AF_UNSPEC as _;
        let mut record = row(c"first");
        record.ifa_addr = (&raw const local).cast_mut().cast();
        record.ifa_netmask = (&raw mut mask).cast();
        let mut sample = NetworkSurvey::default();
        // SAFETY: Both stack objects outlive collection and hold the reported bytes.
        #[expect(unsafe_code, reason = "borrow a compact IPv6 mask")]
        let result = unsafe { super::collect(&mut sample, &record, index) };
        if let Some(expected) = expected {
            result.expect("consistent scope");
            assert_eq!(sample.addresses().len(), 1);
            let address = sample.addresses()[0];
            assert_eq!(address.prefix(), expected);
            assert_eq!(address.index().get(), 7);
            assert!(address.address() == Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1));
        } else {
            assert!(result.is_err());
            assert!(sample.addresses().is_empty());
        }
    }
}
