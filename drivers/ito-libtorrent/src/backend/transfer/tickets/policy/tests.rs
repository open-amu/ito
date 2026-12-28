//! A drained request has the same policy as one polled during a control.

use super::*;
use std::time::Duration;

#[test]
fn ordinary_work_and_pause_never_retain_data_and_only_pause_can_wait_for_sync() {
    use StoreFailure::{OutcomeUnknown, Unauthorized, Unavailable};
    for mut policy in [TicketPolicy::Ordinary, TicketPolicy::Pause] {
        for cause in [Unauthorized, Unavailable, OutcomeUnknown] {
            for effect in [Effect::Read, Effect::Write, Effect::Upload, Effect::Clear] {
                assert!(!policy.defer(&effect, cause, || panic!("unexpected audit")));
            }
            assert_eq!(
                policy.defer(&Effect::Flush, cause, || panic!("unexpected audit")),
                matches!(policy, TicketPolicy::Pause) && cause == Unavailable
            );
        }
    }
}

#[test]
fn a_recheck_defers_only_its_own_data_or_unavailable_flush_and_paces_the_next_turn() {
    use StoreFailure::{Busy, OutcomeUnknown, Unauthorized, Unavailable};
    for cause in [Unauthorized, Unavailable, OutcomeUnknown, Busy] {
        for (effect, expected) in [
            (Effect::Read, matches!(cause, Unauthorized | Unavailable)),
            (Effect::Write, matches!(cause, Unauthorized | Unavailable)),
            (Effect::Flush, cause == Unavailable),
            (Effect::Clear, false),
            (Effect::Upload, false),
        ] {
            let mut policy = TicketPolicy::Ordinary;
            policy.begin_recheck();
            let before = Instant::now();
            assert_eq!(policy.defer(&effect, cause, || Err(Unavailable)), expected);
            assert_eq!(policy.ready(before), !expected);
            assert!(policy.ready(Instant::now() + Duration::from_millis(10)));
            policy.completed();
            assert!(policy.ready(before));
        }
    }
}
