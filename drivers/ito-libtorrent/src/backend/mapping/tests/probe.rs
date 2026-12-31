//! Unsupported gateways must not acquire leases, even if a reply is lost.
//! A successful address response grants no endpoint or publication rights.

use super::{MappingStatus::*, *};

const ADDRESS: [u8; 12] = [0, 128, 0, 0, 0, 0, 0, 100, 192, 0, 2, 1];

impl Router {
    fn expect_probe(&self) {
        let mut packet = [0; 13];
        assert_eq!(self.peer.recv(&mut packet).expect("address request"), 2);
        assert_eq!(packet[..2], [0, 0]);
        self.quiet();
    }
}

#[test]
fn a_silent_gateway_never_receives_a_mapping_or_a_delete() {
    let mut router = Router::start(true);
    for delay in [250, 500, 1000] {
        assert_eq!(router.check(), Pending);
        router.expect_probe();
        router.now += Duration::from_millis(delay - 1);
        assert_eq!(router.check(), Pending);
        router.quiet();
        router.now += Duration::from_millis(1);
    }
    assert_eq!(router.check(), Failed);
    assert_eq!(router.reply(&ADDRESS), Failed);
    assert_eq!(router.mapping.revoke(router.now), Failed);
    router.quiet();
}

#[test]
fn the_probe_deadline_precedes_a_queued_success_even_after_missed_turns() {
    for attempts in [1, 2, 3] {
        let mut router = Router::start(true);
        let start = router.now;
        for delay in [250, 500, 1000].into_iter().take(attempts) {
            assert_eq!(router.check(), Pending);
            router.expect_probe();
            router.now += Duration::from_millis(delay);
        }
        router.now = start + Duration::from_millis(1750);
        assert_eq!(router.reply(&ADDRESS), Failed);
        assert_eq!(router.check(), Failed);
        router.quiet();
    }
}

#[test]
fn a_suspended_owner_cannot_restart_the_probe_after_its_budget() {
    let mut router = Router::start(false);
    assert_eq!(router.check(), Pending);
    router.expect_probe();
    router.now += Duration::from_secs(2);
    assert_eq!(router.check(), Failed);
    assert_eq!(router.mapping.revoke(router.now), Failed);
    router.quiet();
}

#[test]
fn a_hundred_millisecond_poll_keeps_all_three_probes_and_the_last_valid_reply() {
    let mut router = Router::start(false);
    let start = router.now;
    for tick in 0..=17 {
        router.now = start + Duration::from_millis(tick * 100);
        assert_eq!(router.check(), Pending);
        if matches!(tick, 0 | 3 | 8) {
            router.expect_probe();
        } else {
            router.quiet();
        }
    }
    router.now = start + Duration::from_millis(1749);
    assert_eq!(router.reply(&ADDRESS), Pending);
    router.quiet();
    assert!(matches!(router.assign(TCP, STREAM, 7200), Active(_)));
    assert_eq!(router.mapping.revoke(router.now), Releasing);
    assert_eq!(router.deleted(TCP), Released);
}

#[test]
fn a_refusal_fails_without_a_cleanup_obligation() {
    for index in [2, 3] {
        let mut router = Router::start(false);
        assert_eq!(router.check(), Pending);
        router.expect_probe();
        let mut denied = ADDRESS;
        denied[index] = 1;
        assert_eq!(router.reply(&denied), Failed);
        assert_eq!(router.reply(&ADDRESS), Failed);
        assert_eq!(router.mapping.revoke(router.now), Failed);
        router.quiet();
    }
}

#[test]
fn only_a_fresh_exact_address_reply_can_precede_a_separate_mapping_turn() {
    let mut router = Router::start(false);
    assert_eq!(router.reply(&ADDRESS), Pending);
    router.quiet();
    assert_eq!(router.check(), Pending);
    router.expect_probe();
    let mut wrong_version = ADDRESS;
    wrong_version[0] = 1;
    let mut wrong_opcode = ADDRESS;
    wrong_opcode[1] = 129;
    let mut overlong = ADDRESS.to_vec();
    overlong.push(0);
    for wrong in [
        &wrong_version[..],
        &wrong_opcode[..],
        &ADDRESS[..11],
        &overlong,
        &response(TCP, STREAM, 7200, 100),
    ] {
        assert_eq!(router.reply(wrong), Pending);
        router.quiet();
    }
    assert_eq!(router.reply(&ADDRESS), Pending);
    router.quiet();
    // A duplicate queued before the mapping must be discarded on its own turn.
    assert_eq!(router.reply(&ADDRESS), Pending);
    router.quiet();
    assert!(matches!(router.assign(TCP, STREAM, 7200), Active(_)));
    assert_eq!(router.mapping.revoke(router.now), Releasing);
    assert_eq!(router.deleted(TCP), Released);
}

#[test]
fn a_withdrawal_before_or_after_the_probe_response_forbids_the_first_mapping() {
    for answered in [false, true] {
        let mut router = Router::start(true);
        assert_eq!(router.check(), Pending);
        router.expect_probe();
        if answered {
            assert_eq!(router.reply(&ADDRESS), Pending);
        }
        assert_eq!(router.mapping.revoke(router.now), Released);
        assert_eq!(router.reply(&ADDRESS), Released);
        router.quiet();
    }
}
