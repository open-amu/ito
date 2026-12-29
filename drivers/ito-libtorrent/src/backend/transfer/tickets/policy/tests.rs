//! A drained request has the same policy as one polled during a control.

use super::*;
use std::time::Duration;

#[test]
fn ordinary_work_and_pause_never_retain_data_and_only_pause_can_wait_for_sync() {
    use StoreFailure::{Busy, OutcomeUnknown, OutputFull, Unauthorized, Unavailable};
    for mut policy in [TicketPolicy::Ordinary, TicketPolicy::Pause] {
        for cause in [Busy, Unauthorized, Unavailable, OutputFull, OutcomeUnknown] {
            for effect in [Effect::Read, Effect::Write, Effect::Upload, Effect::Clear] {
                assert!(!policy.defer(
                    &effect,
                    cause,
                    || panic!("unexpected audit"),
                    || panic!("unexpected lease check")
                ));
            }
            assert_eq!(
                policy.defer(
                    &Effect::Flush,
                    cause,
                    || panic!("unexpected audit"),
                    || false
                ),
                matches!(policy, TicketPolicy::Pause)
                    && matches!(cause, Busy | Unavailable | OutputFull)
            );
        }
    }
}

#[test]
fn a_pause_defers_a_denied_flush_only_while_the_original_lease_is_pending() {
    use StoreFailure::{OutcomeUnknown, Unauthorized};
    let mut pause = TicketPolicy::Pause;
    for pending in [true, false] {
        assert_eq!(
            pause.defer(
                &Effect::Flush,
                Unauthorized,
                || panic!("unexpected audit"),
                || pending
            ),
            pending
        );
    }
    assert!(!pause.defer(
        &Effect::Flush,
        OutcomeUnknown,
        || panic!("unexpected audit"),
        || panic!("unknown sync")
    ));
}

#[test]
fn a_busy_or_displaced_audit_cannot_turn_an_outage_into_a_short_read() {
    use StoreFailure::{Busy, Unauthorized, Unavailable};
    let mut policy = TicketPolicy::Ordinary;
    policy.begin_recheck();
    for cause in [Busy, Unauthorized, Unauthorized, Unavailable] {
        assert!(policy.defer(&Effect::Read, Unavailable, || Err(cause), || true));
    }
    assert!(policy.defer(&Effect::Read, Unavailable, || Ok(()), || false));
    assert!(!policy.defer(&Effect::Read, Unavailable, || Ok(()), || false));
}

#[test]
fn a_recheck_defers_only_its_own_data_or_unavailable_flush_and_paces_the_next_turn() {
    use StoreFailure::{Busy, OutcomeUnknown, Unauthorized, Unavailable};
    for cause in [Unauthorized, Unavailable, OutcomeUnknown, Busy] {
        for (effect, expected) in [
            (
                Effect::Read,
                matches!(cause, Unauthorized | Unavailable | Busy),
            ),
            (
                Effect::Write,
                matches!(cause, Unauthorized | Unavailable | Busy),
            ),
            (Effect::Flush, matches!(cause, Unavailable | Busy)),
            (Effect::Clear, false),
            (Effect::Upload, false),
        ] {
            let mut policy = TicketPolicy::Ordinary;
            policy.begin_recheck();
            let before = Instant::now();
            assert_eq!(
                policy.defer(&effect, cause, || Err(Unavailable), || false),
                expected
            );
            assert_eq!(policy.ready(before), !expected);
            assert!(policy.ready(Instant::now() + Duration::from_millis(10)));
            policy.completed();
            assert!(policy.ready(before));
        }
    }
}

#[test]
fn an_upload_denial_is_final_even_when_the_file_returns_before_the_audit() {
    use StoreFailure::{Busy, Unauthorized, Unavailable};
    for cause in [Busy, Unauthorized] {
        assert!(refuse_upload(cause, || panic!("denied reads cannot probe")));
    }
    assert!(refuse_upload(Unavailable, || false));
    assert!(!refuse_upload(Unavailable, || true));
}
