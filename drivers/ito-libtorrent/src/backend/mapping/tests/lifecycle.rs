//! Publish only a complete, unexpired set. A disappearing authorization
//! cannot be restored by a late reply or an old host snapshot.

use super::{MappingStatus::*, *};

#[test]
fn tcp_and_udp_are_serialized_and_renew_the_actual_assigned_ports() {
    let mut router = Router::new(true);
    let start = router.now;
    assert_eq!(router.assign(TCP, 1024, 60), Pending);
    assert_eq!(router.check(), Pending);
    router.expect(UDP, DATAGRAM);
    router.now += Duration::from_secs(1);
    let Active(both) = router.reply(&response(UDP, 65535, 120, 101)) else {
        panic!("missing second mapping");
    };
    assert_eq!((both.tcp(), both.udp()), (1024, Some(65535)));
    assert_eq!(both.expires(), start + Duration::from_secs(60));
    assert_eq!(both.renew_at(), start + Duration::from_secs(30));
    router.now = both.renew_at() - Duration::from_nanos(1);
    assert_eq!(router.check(), Active(both));
    router.quiet();
    router.now = both.renew_at();
    assert_eq!(router.check(), Active(both));
    router.expect(TCP, 1024);
    let Active(renewed) = router.reply(&response(TCP, 2048, 240, 130)) else {
        panic!("renewal not published");
    };
    assert_eq!((renewed.tcp(), renewed.udp()), (2048, Some(65535)));
    assert_eq!(renewed.expires(), start + Duration::from_secs(120));
    router.now = renewed.renew_at();
    assert_eq!(router.check(), Active(renewed));
    router.expect(UDP, 65535);
    assert!(matches!(
        router.reply(&response(UDP, 65535, 480, 160)),
        Active(_)
    ));
    assert_eq!(router.mapping.revoke(router.now), Releasing);
    assert_eq!(router.deleted(TCP), Releasing);
    assert_eq!(router.deleted(UDP), Released);
    assert_eq!(router.check(), Released);
    router.quiet();
}

#[test]
fn changing_the_interface_with_unchanged_addresses_retires_the_old_grant() {
    let mut router = Router::new(false);
    assert!(matches!(router.assign(TCP, STREAM, 7200), Active(_)));
    let grant = router.mapping.grant();
    let replacement = MappingGrant::new(
        grant.gateway(),
        grant.local(),
        NonZeroU32::new(2).expect("new interface"),
        grant.tcp(),
        grant.udp(),
    )
    .expect("new host identity");
    assert_eq!(
        router.mapping.check(Some(replacement), router.now),
        Releasing
    );
    assert_eq!(router.deleted(TCP), Released);
    assert_eq!(router.check(), Released);
    router.quiet();
}

#[test]
fn expiry_and_epoch_loss_withdraw_the_old_mapping_and_require_cleanup() {
    for seconds in [30, 60] {
        let mut router = Router::new(false);
        assert!(matches!(router.assign(TCP, STREAM, 60), Active(_)));
        router.now += Duration::from_secs(seconds);
        if seconds == 30 {
            assert!(matches!(router.check(), Active(_)));
            router.expect(TCP, STREAM);
            // Increasing gateway clock but far too little elapsed gateway time.
            assert_eq!(router.reply(&response(TCP, STREAM, 60, 104)), Releasing);
        } else {
            assert_eq!(router.check(), Releasing);
        }
        assert_eq!(router.deleted(TCP), Failed);
        assert_eq!(router.check(), Failed);
        router.quiet();
    }
}

#[test]
fn dropping_an_unfinished_group_attempts_to_delete_both_protocols() {
    let mut router = Router::new(true);
    assert_eq!(router.assign(TCP, STREAM, 300), Pending);
    assert!(matches!(router.assign(UDP, DATAGRAM, 300), Active(_)));
    drop(router.mapping);
    request(&router.peer, TCP, 0);
    request(&router.peer, UDP, 0);
}

#[test]
fn a_short_tcp_renewal_cannot_preempt_establishing_udp() {
    let mut router = Router::new(true);
    assert_eq!(router.assign(TCP, STREAM, 2), Pending);
    router.now += Duration::from_secs(1);
    assert_eq!(router.check(), Pending);
    router.expect(UDP, DATAGRAM);
    assert!(matches!(
        router.reply(&response(UDP, DATAGRAM, 120, 101)),
        Active(_)
    ));
    assert!(matches!(router.check(), Active(_)));
    router.expect(TCP, STREAM);
}

#[test]
fn an_old_grant_queued_before_renewal_cannot_extend_the_old_lease() {
    let mut router = Router::new(false);
    let Active(first) = router.assign(TCP, STREAM, 2) else {
        panic!("missing short lease");
    };
    // NAT-PMP has no transaction ID. A duplicate already queued before
    // the next request is not an answer to the renewal.
    assert_eq!(router.reply(&response(TCP, STREAM, 2, 100)), Active(first));
    router.now = first.renew_at();
    assert_eq!(router.check(), Active(first));
    assert_eq!(router.check(), Active(first));
    router.expect(TCP, STREAM);
    let Active(extended) = router.reply(&response(TCP, 8888, 300, 101)) else {
        panic!("genuine renewal was lost");
    };
    assert_eq!(extended.tcp(), 8888);
    assert!(extended.expires() > first.expires());
}
