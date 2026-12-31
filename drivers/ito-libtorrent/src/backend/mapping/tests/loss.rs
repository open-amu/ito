//! A lost or mismatched answer is never evidence of a grant or teardown.
//! A failed delete still leaves the other leg with an independent obligation.

use super::{MappingStatus::*, *};

#[test]
fn wrong_opcode_port_version_or_length_cannot_satisfy_a_request() {
    let mut router = Router::new(false);
    assert_eq!(router.check(), Pending);
    router.expect(TCP, STREAM);
    let valid = response(TCP, STREAM, 7200, 100);
    for byte in [0, 1, 9] {
        let mut wrong = valid;
        wrong[byte] ^= 1;
        assert_eq!(router.reply(&wrong), Pending);
    }
    assert_eq!(router.reply(&valid[..15]), Pending);
    let mut trailing = valid.to_vec();
    trailing.push(0);
    assert_eq!(router.reply(&trailing), Pending);
    assert!(matches!(router.reply(&valid), Active(_)));
    assert_eq!(router.mapping.revoke(router.now), Releasing);
    assert_eq!(router.reply(&valid), Releasing);
    assert_eq!(router.deleted(TCP), Released);
}

#[test]
fn an_impossible_positive_response_is_never_advertised() {
    for (port, seconds) in [
        (0, 10),
        (1023, 10),
        (5000, 0),
        (5000, 7201),
        (5000, u32::MAX),
    ] {
        let mut router = Router::new(false);
        assert_eq!(router.assign(TCP, port, seconds), Releasing);
        assert_eq!(router.deleted(TCP), Failed);
    }
}

#[test]
fn timeouts_back_off_without_blocking_or_abandoning_an_unacknowledged_mapping() {
    let mut router = Router::new(false);
    for retry in 0..9 {
        assert_eq!(router.check(), Pending);
        router.expect(TCP, STREAM);
        router.now += Duration::from_millis((250 << retry) - 1);
        assert_eq!(router.check(), Pending);
        router.quiet();
        router.now += Duration::from_millis(1);
    }
    assert_eq!(router.check(), Releasing);
    assert_eq!(router.deleted(TCP), Failed);
}

#[test]
fn cancelling_an_unanswered_request_never_opens_the_second_protocol() {
    let mut router = Router::new(true);
    assert_eq!(router.check(), Pending);
    router.expect(TCP, STREAM);
    assert_eq!(router.mapping.revoke(router.now), Releasing);
    assert_eq!(router.reply(&response(TCP, 8888, 60, 100)), Releasing);
    assert_eq!(router.deleted(TCP), Released);
    assert_eq!(router.check(), Released);
    router.quiet();
}

#[test]
fn a_refused_second_leg_and_lost_delete_are_reported_after_best_effort_cleanup() {
    let mut router = Router::new(true);
    assert_eq!(router.assign(TCP, STREAM, 7200), Pending);
    assert_eq!(router.check(), Pending);
    router.expect(UDP, DATAGRAM);
    let mut error = response(UDP, 0, 0, 100);
    error[3] = 2;
    assert_eq!(router.reply(&error), Releasing);
    for retry in 0..3 {
        router.expect(TCP, 0);
        router.now += Duration::from_millis(250 << retry);
        assert_eq!(router.check(), Releasing);
    }
    assert_eq!(router.deleted(UDP), CleanupFailed);
    assert_eq!(router.mapping.revoke(router.now), CleanupFailed);
    router.quiet();
}

#[test]
fn a_late_answer_cannot_restart_a_short_expired_lease() {
    let mut router = Router::new(false);
    assert_eq!(router.check(), Pending);
    router.expect(TCP, STREAM);
    router.now += Duration::from_secs(1);
    assert_eq!(router.reply(&response(TCP, STREAM, 1, 100)), Releasing);
    assert_eq!(router.deleted(TCP), Failed);
}

#[test]
fn a_tcp_delete_ack_starts_udp_but_leaves_a_duplicate_for_the_next_turn() {
    let mut router = Router::new(true);
    assert_eq!(router.assign(TCP, STREAM, 7200), Pending);
    assert!(matches!(router.assign(UDP, DATAGRAM, 7200), Active(_)));
    assert_eq!(router.mapping.revoke(router.now), Releasing);
    router.expect(TCP, 0);
    let ack = response(TCP, 0, 0, 130);
    router.peer.send(&ack).expect("first acknowledgement");
    assert_eq!(router.reply(&ack), Releasing);
    router.expect(UDP, 0);
    let mut queued = [0; 17];
    assert_eq!(router.mapping.socket.peek(&mut queued).ok(), Some(16));
    assert_eq!(queued[..16], ack);
    assert_eq!(router.check(), Releasing);
    assert_eq!(router.reply(&response(UDP, 0, 0, 130)), Released);
    router.quiet();
}
