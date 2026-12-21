//! Preserve independent counter resets and time gaps across persistence.

use super::super::SharingGaps;
use super::*;

fn round_trip(stats: &SharingStats) {
    assert_eq!(
        SharingStats::rebuild(
            stats.last_sample().clone(),
            stats.downloaded_bytes(),
            stats.uploaded_bytes(),
            stats.active_ms(),
            stats.gaps(),
        ),
        Ok(stats.clone())
    );
}

#[test]
fn all_gap_combinations_survive_a_checkpoint_and_a_new_clock_origin() {
    for mask in 0..8 {
        let gaps = SharingGaps {
            download: mask & 1 != 0,
            upload: mask & 2 != 0,
            active: mask & 4 != 0,
        };
        let traffic = initial()
            .observe(sample(1, 1, 10, 20), ActiveSince(0))
            .expect("traffic");
        let next = traffic
            .observe(
                sample(
                    1,
                    2,
                    if gaps.download { 0 } else { 10 },
                    if gaps.upload { 0 } else { 20 },
                ),
                if gaps.active {
                    UnknownInterval
                } else {
                    Inactive
                },
            )
            .expect("reset");
        assert_eq!(next.gaps(), gaps);
        round_trip(&next);
        round_trip(&next.restart(sample(2, 0, 0, 0)).expect("new origin"));
        round_trip(
            &next
                .restart_with_gap(sample(2, 0, 0, 0))
                .expect("lost origin"),
        );
    }
}

#[test]
fn impossible_first_session_totals_and_zero_duration_gaps_are_rejected() {
    for (tick, download, upload, active, gaps) in [
        (0, 1, 0, 0, SharingGaps::default()),
        (1, 11, 0, 0, SharingGaps::default()),
        (1, 0, 21, 0, SharingGaps::default()),
        (1, 0, 0, 2, SharingGaps::default()),
        (
            1,
            1,
            0,
            0,
            SharingGaps {
                download: true,
                ..SharingGaps::default()
            },
        ),
        (
            1,
            0,
            0,
            1,
            SharingGaps {
                active: true,
                ..SharingGaps::default()
            },
        ),
    ] {
        assert_eq!(
            SharingStats::rebuild(sample(1, tick, 10, 20), download, upload, active, gaps),
            Err(InvalidSharingHistory)
        );
    }
}

#[test]
fn a_surveyed_writer_keeps_its_raw_counters_without_inheriting_a_previous_hosts_clock() {
    let old = initial()
        .observe(sample(1, 500, 100, 19), ActiveSince(0))
        .expect("old host");
    let observed = old.after_restore();
    assert!(observed.clock_rebased());
    assert_eq!(observed.last_sample().monotonic_ms, 0);
    let latest = observed
        .observe(sample(1, 1, 103, 20), Inactive)
        .expect("fresh clock");
    assert_eq!(latest.downloaded_bytes(), 103);
    assert_eq!(latest.uploaded_bytes(), 20);
    assert_eq!(latest.active_ms(), 500);
    assert_eq!(latest.ratio(), None);
    assert_eq!(
        latest,
        SharingStats::rebuild_restored(latest.last_sample().clone(), 103, 20, 500)
    );
    assert!(
        !latest
            .restart_with_gap(sample(2, 0, 0, 0))
            .expect("new writer")
            .clock_rebased()
    );
}
