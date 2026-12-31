//! Completion, byte limits, active time and ratios are independent facts.

use super::*;
use crate::sharing::SharingCondition::*;

#[test]
fn totals_keep_independent_gaps_and_the_exact_reason_for_stopping() {
    use crate::SharingTotals;

    assert!(size_of::<SharingTotals>() <= 32);
    assert_eq!(SharingTotals::default(), initial().totals());
    assert_eq!(SharingTotals::default().ratio(), None);
    let ratio = Ratio {
        uploaded: 1,
        downloaded: 64,
    };
    let terms = [WantedComplete, UploadedBytes(128), ActiveMillis(8), ratio];
    let exact = initial()
        .observe(sample(1, 8, 8192, 128), ActiveSince(0))
        .expect("exact");
    let sleep = exact
        .observe(sample(1, 10, 8192, 128), UnknownInterval)
        .expect("no clock proof");
    let gap = exact.after_restore();
    for stats in [&exact, &sleep, &gap] {
        let totals = stats.totals();
        assert_eq!(totals.downloaded_bytes(), 8192);
        assert_eq!(totals.uploaded_bytes(), 128);
        assert_eq!(totals.active_ms(), 8);
        assert_eq!(totals.gaps(), stats.gaps());
        assert_eq!(totals.is_complete(), stats == &exact);
        assert_eq!(UploadedBytes(128).evaluate(totals, None), Stop);
        assert_eq!(ActiveMillis(8).evaluate(totals, None), Stop);
        assert_eq!(WantedComplete.evaluate(totals, None), Unknown);
        assert_eq!(
            WantedComplete.evaluate(totals, Some(Completion::Incomplete)),
            Continue
        );
        if stats == &gap {
            assert_eq!(totals.ratio(), None);
            assert_eq!(ratio.evaluate(totals, None), HoldForRatio);
        } else {
            assert_eq!(totals.ratio(), Some((128, 8192)));
            assert_eq!(ratio.evaluate(totals, None), Stop);
        }
        for goal in [
            SharingGoal::MANUAL_STOP,
            SharingGoal::CONTINUOUS,
            SharingGoal::any(&terms).expect("any"),
            SharingGoal::all(&terms).expect("all"),
        ] {
            for completion in [
                None,
                Some(Completion::Incomplete),
                Some(Completion::WantedOnly),
            ] {
                assert_eq!(
                    goal.evaluate_totals(totals, completion),
                    goal.evaluate(stats, completion)
                );
            }
        }
    }
}

#[test]
fn a_confirmed_restart_credits_only_new_bytes_towards_three_halves() {
    const GIB: u64 = 1 << 30;
    let goal = SharingGoal::any(&[Ratio {
        uploaded: 3,
        downloaded: 2,
    }])
    .expect("ratio");
    let stats = initial()
        .observe(sample(1, 20, 4 * GIB, 5 * GIB), ActiveSince(0))
        .expect("before shutdown");
    assert_eq!(goal.evaluate(&stats, None), Continue);
    let after = stats
        .restart(sample(2, 0, 0, 0))
        .expect("confirmed restart")
        .observe(sample(2, 5, 0, GIB), ActiveSince(0))
        .expect("new traffic");
    assert_eq!(after.ratio(), Some((6 * GIB, 4 * GIB)));
    assert_eq!(after.active_ms(), 25);
    assert!(after.is_complete());
    assert_eq!(goal.evaluate(&after, None), Stop);

    let unclean = stats
        .restart_with_gap(sample(2, 0, 99, 100))
        .expect("gap")
        .observe(sample(2, 5, 99, 100 + GIB), ActiveSince(0))
        .expect("new traffic");
    assert_eq!(unclean.uploaded_bytes(), 6 * GIB);
    assert_eq!(unclean.downloaded_bytes(), 4 * GIB);
    assert_eq!(unclean.active_ms(), 25);
    assert!(!unclean.is_complete());
    assert_eq!(goal.evaluate(&unclean, None), HoldForRatio);
    assert_eq!(unclean.ratio(), None);
}

#[test]
fn canonical_goals_reject_missing_repeated_or_zero_conditions() {
    for terms in [
        &[][..],
        &[WantedComplete, WantedComplete],
        &[UploadedBytes(1), UploadedBytes(2)],
        &[UploadedBytes(0)],
        &[ActiveMillis(0)],
        &[Ratio {
            uploaded: 0,
            downloaded: 1,
        }],
        &[Ratio {
            uploaded: 1,
            downloaded: 0,
        }],
    ] {
        assert_eq!(SharingGoal::any(terms), Err(InvalidSharingGoal));
        assert_eq!(SharingGoal::all(terms), Err(InvalidSharingGoal));
    }
    let thresholds = [
        Ratio {
            uploaded: 3,
            downloaded: 2,
        },
        ActiveMillis(3),
    ];
    let reordered = [
        ActiveMillis(3),
        Ratio {
            uploaded: 15,
            downloaded: 10,
        },
    ];
    assert_eq!(SharingGoal::all(&thresholds), SharingGoal::all(&reordered));
    assert_ne!(SharingGoal::any(&thresholds), SharingGoal::all(&thresholds));
}

#[test]
fn a_zero_denominator_leaves_the_ratio_unknown_without_blocking_independent_goals() {
    let stats = initial()
        .observe(sample(1, 1, 0, 100), Inactive)
        .expect("imported data");
    assert!(stats.is_complete());
    assert_eq!(stats.ratio(), None);
    let ratio = Ratio {
        uploaded: 1,
        downloaded: 1,
    };
    for (bytes, any, all) in [(100, Stop, Unknown), (101, Unknown, Continue)] {
        let terms = [ratio, UploadedBytes(bytes)];
        assert_eq!(
            SharingGoal::any(&terms)
                .expect("any")
                .evaluate(&stats, None),
            any
        );
        assert_eq!(
            SharingGoal::all(&terms)
                .expect("all")
                .evaluate(&stats, None),
            all
        );
    }
    assert_eq!(SharingGoal::MANUAL_STOP.evaluate(&stats, None), Stop);
    assert_eq!(SharingGoal::CONTINUOUS.evaluate(&stats, None), Continue);
}

#[test]
fn adjacent_ratios_at_the_counter_limit_remain_distinguishable() {
    let max = u64::MAX;
    let goal = SharingGoal::any(&[Ratio {
        uploaded: max,
        downloaded: max - 1,
    }])
    .expect("ratio");
    for (download, expected) in [(max, Continue), (max - 1, Stop), (max - 2, Stop)] {
        let stats = initial()
            .observe(sample(1, 1, download, max), Inactive)
            .expect("sample");
        assert_eq!(goal.evaluate(&stats, None), expected);
    }
}

#[test]
fn active_zero_speed_time_counts_but_pauses_and_unverified_sleep_do_not() {
    let stats = initial()
        .observe(sample(1, 10, 0, 0), ActiveSince(0))
        .expect("eligible")
        .observe(sample(1, 50, 0, 0), Inactive)
        .expect("paused")
        .observe(sample(1, 51, 0, 0), ActiveSince(50))
        .expect("eligible again");
    assert_eq!(stats.active_ms(), 11);
    let goal = SharingGoal::any(&[ActiveMillis(12)]).expect("time threshold");
    assert_eq!(goal.evaluate(&stats, None), Continue);
    let certain = stats
        .observe(sample(1, 52, 0, 0), ActiveSince(51))
        .expect("time");
    assert_eq!(goal.evaluate(&certain, None), Stop);
    let uncertain = stats
        .observe(sample(1, 100, 1, 2), UnknownInterval)
        .expect("sleep");
    assert_eq!(uncertain.active_ms(), 11);
    assert_eq!(uncertain.ratio(), Some((2, 1)));
    assert_eq!(goal.evaluate(&uncertain, None), Unknown);
    let resumed = uncertain
        .observe(sample(1, 101, 1, 2), ActiveSince(100))
        .expect("one proven millisecond");
    assert_eq!(resumed.active_ms(), 12);
    assert!(!resumed.is_complete());
    assert_eq!(goal.evaluate(&resumed, None), Stop);
}

#[test]
fn completing_the_current_selection_can_request_a_stop_without_claiming_a_full_seed() {
    use crate::{FileId, FileManifest, LayoutEntry, ManifestId, Selection};

    let key = ManifestId::new(1).expect("manifest");
    let wanted = FileId::new(3).expect("selected");
    let manifest = FileManifest::new(
        key,
        4,
        &[
            LayoutEntry::Payload {
                file_id: wanted,
                bytes: 2,
            },
            LayoutEntry::Payload {
                file_id: FileId::new(4).expect("neighbor"),
                bytes: 6,
            },
        ],
    )
    .expect("layout");
    let choice = Selection::new(&manifest, key, &[wanted]).expect("choice");
    let version = choice.selection_version();
    let readback = choice
        .confirm(&manifest, version, &[true, false])
        .expect("slots");
    let goal = SharingGoal::any(&[WantedComplete]).expect("goal");
    let stats = initial();
    for (pieces, expected, decision) in [
        ([false, true], Completion::Incomplete, Continue),
        ([true, false], Completion::WantedOnly, Stop),
        ([true, true], Completion::AllVerified, Stop),
    ] {
        let state = readback.completion(key, version, &pieces).expect("bitmap");
        assert_eq!(state, expected);
        assert_eq!(goal.evaluate(&stats, Some(state)), decision);
    }
}

#[test]
fn a_missing_priority_acknowledgement_leaves_only_completion_undecided() {
    let stats = initial()
        .observe(sample(1, 1, 0, 8), Inactive)
        .expect("traffic");
    let completion = SharingGoal::any(&[WantedComplete]).expect("wanted only");
    assert_eq!(completion.evaluate(&stats, None), Unknown);
    for (bytes, any, all) in [(8, Stop, Unknown), (9, Unknown, Continue)] {
        let targets = [WantedComplete, UploadedBytes(bytes)];
        assert_eq!(
            SharingGoal::any(&targets)
                .expect("any")
                .evaluate(&stats, None),
            any
        );
        assert_eq!(
            SharingGoal::all(&targets)
                .expect("all")
                .evaluate(&stats, None),
            all
        );
    }
}

#[test]
fn ratio_gaps_suspend_automatic_sharing_without_masking_a_met_alternative() {
    let ratio = Ratio {
        uploaded: 1,
        downloaded: 1,
    };
    let stats = initial()
        .observe(sample(1, 1, 10, 9), ActiveSince(0))
        .expect("exact");
    for gap in [
        stats.restart_with_gap(sample(2, 2, 5, 5)).expect("crash"),
        stats
            .observe(sample(1, 2, 10, 5), Inactive)
            .expect("upload reset"),
        stats
            .observe(sample(1, 2, 5, 9), Inactive)
            .expect("download reset"),
    ] {
        let goal = SharingGoal::any(&[ratio]).expect("ratio");
        assert_eq!(goal.evaluate(&gap, None), HoldForRatio);
        let mut later = gap.last_sample().clone();
        later.monotonic_ms += 1;
        later.uploaded_bytes += 100;
        let after = gap.observe(later, ActiveSince(2)).expect("later counters");
        assert_eq!(after.ratio(), None);
        assert_eq!(
            goal.evaluate(&after, Some(Completion::WantedOnly)),
            HoldForRatio
        );
        for (condition, any) in [
            (UploadedBytes(109), Stop),
            (ActiveMillis(100), HoldForRatio),
            (WantedComplete, HoldForRatio),
        ] {
            for terms in [[condition, ratio], [ratio, condition]] {
                assert_eq!(
                    SharingGoal::any(&terms)
                        .expect("any")
                        .evaluate(&after, None),
                    any
                );
                assert_eq!(
                    SharingGoal::all(&terms)
                        .expect("all")
                        .evaluate(&after, None),
                    HoldForRatio
                );
            }
        }
        assert_eq!(SharingGoal::CONTINUOUS.evaluate(&after, None), Continue);
        assert_eq!(SharingGoal::MANUAL_STOP.evaluate(&after, None), Stop);
    }
}

#[test]
fn zero_downloads_can_be_temporary_but_imported_content_needs_an_explicit_goal() {
    let goal = SharingGoal::any(&[Ratio {
        uploaded: 1,
        downloaded: 1,
    }])
    .expect("ratio");
    let stats = initial();
    for completion in [None, Some(Completion::Incomplete)] {
        assert_eq!(goal.evaluate(&stats, completion), Unknown);
    }
    for completion in [Completion::AllVerified, Completion::WantedOnly] {
        assert_eq!(goal.evaluate(&stats, Some(completion)), HoldForRatio);
    }
    let after = stats
        .observe(sample(1, 1, 5, 6), UnknownInterval)
        .expect("clock gap");
    assert_eq!(goal.evaluate(&after, None), Stop);
}
