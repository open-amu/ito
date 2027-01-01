//! Refuse incomplete observations and overflows before returning any
//! address to the managed profile.

use super::*;
use std::net::{Ipv4Addr, Ipv6Addr};

#[test]
fn a_bad_family_prefix_or_unknown_index_cannot_be_reported() {
    let mut sample = NetworkSurvey::default();
    for (ip, limit) in [
        (IpAddr::V4(Ipv4Addr::LOCALHOST), 32),
        (Ipv6Addr::LOCALHOST.into(), 128),
    ] {
        assert!(sample.address(0, ip, limit, true).is_err());
        assert!(sample.address(1, ip, limit + 1, true).is_err());
        assert!(sample.route(0, ip).is_err());
        assert!(sample.addresses().is_empty() && sample.routes().is_empty());
    }
}

#[test]
fn keep_distinct_owners_and_routes_without_leaking_their_values() {
    let mut sample = NetworkSurvey::default();
    let ip = IpAddr::from([192, 0, 2, 15]);
    for index in [4, 7] {
        sample.address(index, ip, 24, index == 7).expect("address");
        sample
            .route(index, [192, 0, 2, 1].into())
            .expect("next hop");
    }
    assert_eq!(sample.addresses().len(), 2);
    assert_eq!(sample.routes().len(), 2);
    assert_ne!(sample.addresses()[0].index(), sample.addresses()[1].index());
    assert!(!sample.addresses()[0].up() && sample.addresses()[1].up());
    assert_eq!(sample.addresses()[1].prefix(), 24);
    assert!(sample.addresses()[0].address() == ip);
    assert!(sample.routes()[1].gateway() == IpAddr::from([192, 0, 2, 1]));
    assert_eq!(sample.routes()[1].index().get(), 7);
    for debug in [
        format!("{sample:?}"),
        format!("{:?}", sample.routes()),
        format!("{:?}", sample.addresses()),
    ] {
        assert!(!debug.contains("192.0.2"));
    }
}

#[test]
fn neither_family_can_overrun_the_tables() {
    let mut sample = NetworkSurvey::default();
    let ip = IpAddr::from([192, 0, 2, 1]);
    for index in 1..=MAX_RECORDS {
        sample.address(index as u32, ip, 24, true).expect("room");
        sample.route(index as u32, ip).expect("room");
    }
    assert!(sample.address(1, ip, 24, false).is_err());
    assert!(sample.route(1, ip).is_err());
    assert_eq!(sample.routes().len(), MAX_RECORDS);
    assert_eq!(sample.addresses().len(), MAX_RECORDS);
}

#[cfg(target_os = "ios")]
#[test]
fn the_simulator_reads_its_own_interface_table_twice() {
    for _ in 0..2 {
        let current = observe().expect("interface sample");
        assert!(
            current
                .addresses()
                .iter()
                .any(|entry| entry.up() && entry.address().is_loopback())
        );
        assert!(current.routes().len() <= MAX_RECORDS);
    }
}
