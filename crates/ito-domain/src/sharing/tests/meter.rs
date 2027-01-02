//! Active time has its own reset and uncertainty rules. Neither pauses nor
//! changing a goal may create traffic or elapsed time.

use super::*;
use crate::{SharingCondition, SharingPolicy};

#[test]
fn changed_meters_require_new_ticks_and_only_native_deltas_count() {
    let first = initial()
        .observe_meter(sample(1, 20, 10, 7), 15)
        .expect("meter");
    assert_eq!(first.active_ms(), 15);
    assert_eq!(first.active_counter_ms(), 15);
    assert_eq!(
        first.observe_meter(sample(1, 23, 10, 7), 15),
        Ok(first.clone())
    );
    assert_eq!(
        first.observe_meter(sample(1, 20, 10, 7), 16),
        Err(StaleSample)
    );
    assert_eq!(
        first.observe_meter(sample(2, 23, 10, 7), 15),
        Err(StaleExecution)
    );
    assert_eq!(
        first.observe_meter(sample(1, 21, 10, 7), 22),
        Err(InvalidSharingHistory)
    );
    assert_eq!(first.clone().rebuild_meter(16), Err(InvalidSharingHistory));
    let reset = first
        .observe_meter(sample(1, 30, 10, 11), 0)
        .expect("reset");
    assert_eq!(reset.active_ms(), 15);
    assert!(reset.gaps().active);
    assert_eq!(reset.ratio(), Some((11, 10)));
    let resumed = reset
        .observe_meter(sample(1, 80, 10, 12), 3)
        .expect("continue");
    assert_eq!(resumed.active_ms(), 18);
    assert_eq!(resumed.after_restore().active_counter_ms(), 3);
    let fresh = resumed
        .restart_with_gap(sample(2, 0, 0, 0))
        .expect("restart");
    assert_eq!(fresh.active_counter_ms(), 0);
    let final_sample = fresh
        .observe_meter(sample(2, 10, 0, 3), 2)
        .expect("new meter");
    assert_eq!(final_sample.active_ms(), 20);
    assert_eq!(final_sample.uploaded_bytes(), 15);
}

#[test]
fn policy_separates_partial_uploads_complete_seeds_and_unproven_ratios() {
    use Completion::*;
    use SharingPolicy::*;
    for (completion, during, full) in [
        (Incomplete, true, false),
        (WantedOnly, false, false),
        (AllVerified, false, true),
    ] {
        for (policy, permitted) in [
            (Disabled, false),
            (DuringDownload(SharingGoal::CONTINUOUS), during),
            (Seed(SharingGoal::CONTINUOUS), full),
            (Always(SharingGoal::CONTINUOUS), true),
            (Always(SharingGoal::MANUAL_STOP), false),
        ] {
            assert_eq!(policy.permits(&initial(), completion), permitted);
            assert_eq!(
                policy.permits_totals(initial().totals(), completion),
                permitted
            );
        }
    }
    let lower = initial().restart_with_gap(sample(2, 0, 0, 0)).expect("gap");
    let ratio = SharingCondition::Ratio {
        uploaded: 1,
        downloaded: 1,
    };
    let hours = SharingCondition::ActiveMillis(10);
    let blocked = Always(SharingGoal::all(&[hours, ratio]).expect("both"));
    assert!(!blocked.permits(&lower, Incomplete));
    assert!(!blocked.permits_totals(lower.totals(), Incomplete));
    let goal = Always(SharingGoal::any(&[hours]).expect("time"));
    assert!(goal.permits(&lower, AllVerified));
    let later = lower.observe_meter(sample(2, 30, 0, 0), 10).expect("time");
    assert!(!goal.permits(&later, AllVerified));
    assert!(!goal.permits_totals(later.totals(), AllVerified));
}

#[test]
fn a_reset_cannot_publish_active_time_outside_the_first_clock_or_fail_on_rebuild() {
    let reset = initial()
        .observe_meter(sample(1, 1, 1, 1), 1)
        .expect("one active tick")
        .observe_meter(sample(1, 2, 1, 1), 0)
        .expect("reset");
    let later = sample(1, 3, 1, 1);
    for impossible in [2, 3] {
        assert_eq!(
            reset.observe_meter(later.clone(), impossible),
            Err(InvalidSharingHistory)
        );
    }
    let valid = reset
        .observe_meter(later.clone(), 1)
        .expect("another active tick");
    let rebuilt = SharingStats::rebuild(later, 1, 1, 2, valid.gaps()).expect("rebuild");
    assert_eq!(rebuilt.clone().rebuild_meter(4), Err(InvalidSharingHistory));
    assert_eq!(rebuilt.rebuild_meter(1), Ok(valid));
}
