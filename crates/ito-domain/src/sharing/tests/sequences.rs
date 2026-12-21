//! Deterministically enumerate counter traces, clock partitions and the
//! three-valued truth table for every pair of quantitative goals.

use super::*;
use crate::sharing::SharingCondition::*;

#[test]
fn inserting_any_intermediate_reading_or_replay_preserves_a_continuous_interval() {
    for middle_ms in 1..8 {
        for download in 0..=8 {
            for upload in 0..=8 {
                let middle = sample(1, middle_ms, download, upload);
                let last = sample(1, 8, 8, 8);
                let direct = initial()
                    .observe(last.clone(), ActiveSince(0))
                    .expect("full");
                let replayed = initial()
                    .observe(middle.clone(), ActiveSince(0))
                    .expect("part")
                    .observe(middle, ActiveSince(0))
                    .expect("replay")
                    .observe(last, ActiveSince(middle_ms))
                    .expect("rest");
                assert_eq!(direct, replayed);
            }
        }
    }
}

#[test]
fn every_six_reading_trace_credits_only_adjacent_nondecreasing_deltas() {
    // Two bits per native reading give all 4^6 short histories including
    // repeated resets. The oracle sums only strictly positive edges.
    for trace in 0_u64..4096 {
        let mut stats = initial();
        let mut before = 0;
        let mut total = 0;
        let mut exact = true;
        for tick in 1..=6 {
            let after = (trace >> (2 * (tick - 1))) & 3;
            if after > before {
                total += after - before;
            }
            exact &= after >= before;
            before = after;
            stats = stats
                .observe(sample(1, tick, tick, after), Inactive)
                .expect("transition");
            assert_eq!(stats.uploaded_bytes(), total);
            assert_eq!(stats.downloaded_bytes(), tick);
            assert_eq!(stats.is_complete(), exact);
            assert_eq!(stats.ratio(), exact.then_some((total, tick)));
        }
    }
}

#[test]
fn every_pair_of_known_and_unknown_goals_has_a_deterministic_decision() {
    let targets = [UploadedBytes(2), ActiveMillis(2)];
    let any = SharingGoal::any(&targets).expect("any");
    let all = SharingGoal::all(&targets).expect("all");
    for (sent, bytes) in [(0, Unknown), (1, Continue), (3, Stop)] {
        for (interval, time) in [
            (UnknownInterval, Unknown),
            (Inactive, Continue),
            (ActiveSince(0), Stop),
        ] {
            let stats = SharingStats::new(sample(1, 0, 0, 1))
                .observe(sample(1, 2, 0, sent), interval)
                .expect("sample");
            let (either, both) = match (bytes, time) {
                (Stop, Stop) => (Stop, Stop),
                (Continue, Continue) => (Continue, Continue),
                (Continue, Stop) | (Stop, Continue) => (Stop, Continue),
                (Unknown, Stop) | (Stop, Unknown) => (Stop, Unknown),
                (Unknown, Continue) | (Continue, Unknown) => (Unknown, Continue),
                (Unknown, Unknown) => (Unknown, Unknown),
                (HoldForRatio, _) | (_, HoldForRatio) => unreachable!("absolute goals"),
            };
            assert_eq!(any.evaluate(&stats, None), either);
            assert_eq!(all.evaluate(&stats, None), both);
        }
    }
}
