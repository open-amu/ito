//! A tracker and both DHT families can share one query, but not each
//! other's authorization or validation result.

use super::*;
use std::{
    net::{IpAddr, Ipv6Addr, SocketAddrV6},
    sync::atomic::{AtomicUsize, Ordering},
};

const V4: Ipv4Addr = Ipv4Addr::new(11, 0, 0, 1);
const V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 1, 0, 0, 0, 0, 1);

#[test]
fn one_system_answer_has_a_separate_tracker_view_and_two_bootstrap_views() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut lookups = Lookups::default();
    lookups.query = Arc::new(move |name| {
        observed.fetch_add(1, Ordering::Relaxed);
        let mut rows = vec![SocketAddr::from((V6, 0))];
        if name == "both.invalid." {
            rows.push(SocketAddr::from((V4, 0)));
        }
        lookup::addresses(rows)
    });
    let cache = Cache::new(lookups.clone());
    let dns = BootstrapDns::System(cache.bootstrap());
    for (name, expected) in [
        ("both.invalid", Ok(vec![V4])),
        ("six.invalid", Err(TrackerError::Unavailable)),
    ] {
        assert_eq!(read(&cache, name), Err(TrackerError::Busy));
        eventually(|| lookups.idle());
        assert_eq!(read(&cache, name), expected);
        assert_eq!(dns.address(name, true), Some(IpAddr::V6(V6)));
        assert_eq!(
            dns.address(name, false),
            expected.ok().map(|_| IpAddr::V4(V4))
        );
    }
    cache.close();
    assert!(dns.address("both.invalid", true).is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[test]
fn a_tracker_can_retry_a_missing_a_record_without_evicting_the_aaaa_answer() {
    let (send, receive) = mpsc::channel();
    let mut lookups = Lookups::default();
    lookups.query = Arc::new(move |name| {
        assert_eq!(name, "same.invalid.");
        let (reply, answer) = mpsc::channel();
        send.send(reply).expect("lookup");
        answer.recv().expect("controlled reply")
    });
    let tracker = Cache::new(lookups.clone());
    let dns = BootstrapDns::System(tracker.bootstrap());
    let name = "same.invalid";
    let busy = Err(TrackerError::Busy);
    assert_eq!(dns.address(name, true), None);
    receive
        .recv_timeout(Duration::from_secs(5))
        .expect("initial")
        .send(lookup::addresses([(V6, 0).into()]))
        .expect("IPv6 only");
    eventually(|| lookups.idle());
    for unavailable in [true, false] {
        assert_eq!(read(&tracker, name), Err(TrackerError::Unavailable));
        assert_eq!(read(&tracker, name), busy);
        let reply = receive.recv_timeout(Duration::from_secs(5)).expect("retry");
        for _ in 0..8 {
            assert_eq!(dns.address(name, true), Some(V6.into()));
            assert_eq!(read(&tracker, name), busy);
        }
        assert!(receive.try_recv().is_err());
        if unavailable {
            reply
                .send(Err(TrackerError::Unavailable))
                .expect("temporary miss");
        } else {
            reply
                .send(lookup::addresses([(V4, 0).into(), (V6, 0).into()]))
                .expect("both");
        }
        eventually(|| lookups.idle());
    }
    assert_eq!(read(&tracker, name), Ok(vec![V4]));
    assert_eq!(dns.address(name, true), Some(V6.into()));
    assert!(receive.try_recv().is_err());
}

#[test]
fn a_complete_answer_is_checked_before_selecting_a_representative() {
    let a = SocketAddr::from((V4, 0));
    let aaaa = SocketAddr::from((V6, 0));
    for invalid in [
        SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
        SocketAddr::from((V4.to_ipv6_mapped(), 0)),
        SocketAddr::V6(SocketAddrV6::new(V6, 0, 0, 1)),
        SocketAddr::V6(SocketAddrV6::new(V6, 0, 1, 0)),
    ] {
        let reply = lookup::addresses([a, aaaa, invalid]).expect("independent IPv4");
        assert_eq!(reply.bootstrap(true), None);
        assert_eq!(reply.bootstrap(false), Some(V4.into()));
        assert_eq!(reply.tracker(), Ok(&[V4][..]));
    }
    let valid = lookup::addresses([aaaa; MAX_DNS_ANSWERS]).expect("at capacity");
    assert_eq!(valid.bootstrap(true), Some(V6.into()));
    assert!(lookup::addresses([aaaa; MAX_DNS_ANSWERS + 1]).is_err());
    let full = [a; MAX_DNS_ANSWERS];
    let reply = lookup::addresses(full.into_iter().chain([aaaa])).expect("tracker ignores AAAA");
    assert_eq!(reply.tracker(), Ok(&[V4; MAX_DNS_ANSWERS][..]));
    assert_eq!(reply.bootstrap(false), None);
    assert_eq!(reply.bootstrap(true), None);
}
