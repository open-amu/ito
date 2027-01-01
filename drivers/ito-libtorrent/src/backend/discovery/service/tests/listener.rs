//! A verified transfer address is independent of the shared UDP socket.

use super::*;
use ito_lt_sys::ListenerPolicy;

fn listener(port: u16) -> ListenerPolicy {
    ListenerPolicy {
        endpoint: peer(port),
        interface: std::num::NonZeroU32::MIN,
        additional_ipv6: Some("2001:4860:1::1".parse().expect("second family")),
        prefix: None,
        utp: false,
        outbound_tcp: true,
    }
}

#[test]
fn two_ports_on_one_topic_revoke_independently_and_never_announce_a_replaced_address() {
    let (service, probe) = fixture();
    service
        .replace(Some((peer(1).ip(), vec![peer(2000)])))
        .expect("global");
    let a = service.acquire(A).expect("first");
    let b = service.acquire(A).expect("second");
    let now = Instant::now();
    a.collect_at(now, None).expect("not verified");
    assert!(probe.lock().expect("probe").ports.is_empty());
    for _ in 0..2 {
        for (p, port) in [(&a, 4000), (&b, 4001)] {
            p.collect_at(now, Some(listener(port))).expect("verified");
        }
    }
    {
        let state = probe.lock().expect("probe");
        assert_eq!(state.queries, [A]);
        assert_eq!(state.ports, [(A, 4000), (A, 4001)]);
    }
    for _ in 0..2 {
        a.unpublish().expect("before a rebind");
    }
    a.close().expect("gone");
    {
        let state = probe.lock().expect("probe");
        assert_eq!(state.cancelled, [(A, 4000)]);
        assert!(state.released.is_empty());
        assert_eq!(state.closed, 0);
    }
    b.collect_at(now + Duration::from_secs(30), Some(listener(4001)))
        .expect("renew");
    b.collect_at(now + Duration::from_secs(31), None)
        .expect("no longer verified");
    service
        .replace(Some(([11, 1, 1, 2].into(), vec![peer(2000)])))
        .expect("moved");
    b.collect_at(now + Duration::from_secs(62), Some(listener(4001)))
        .expect("old TCP bind");
    b.close().expect("last");
    let state = probe.lock().expect("probe");
    assert_eq!(state.ports, [(A, 4000), (A, 4001), (A, 4001)]);
    assert_eq!(state.cancelled, [(A, 4000), (A, 4001)]);
    assert_eq!(state.closed, 2);
}

#[test]
fn failure_to_release_a_port_needs_a_real_join_before_the_other_subscriber_can_continue() {
    let (service, probe) = fixture();
    let now = Instant::now();
    let ip = listener(4000).ipv6().expect("second family");
    service
        .replace(Some((ip.into(), vec![SocketAddr::new(ip.into(), 2000)])))
        .expect("v6");
    let a = service.acquire(A).expect("a");
    let b = service.acquire(B).expect("b");
    a.collect_at(now, Some(listener(4000))).expect("announce");
    {
        let mut state = probe.lock().expect("probe");
        assert_eq!(state.ports, [(A, 4000)]);
        state.fail_release = true;
        state.fail_close = true;
    }
    assert_eq!(a.unpublish(), Err(DriverError::Native));
    assert!(!b.confirmed());
    assert!(b.poll().is_err());
    assert_eq!(probe.lock().expect("probe").closed, 1);
}
