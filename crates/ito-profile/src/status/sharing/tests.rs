//! Hold reasons, period and counters must refer to one verified observation.

use super::*;
use crate::{SharingGaps, fixture};
use ito_domain::{SharingSample, SharingStats};

fn totals(gaps: SharingGaps) -> SharingTotals {
    let (_, _, binding) = fixture::confirmed(1000);
    SharingStats::rebuild(
        SharingSample {
            binding,
            monotonic_ms: 100,
            downloaded_bytes: 5,
            uploaded_bytes: 7,
        },
        5,
        7,
        42,
        gaps,
    )
    .expect("sample")
    .totals()
}

#[test]
fn a_counter_gap_holds_a_ratio_but_does_not_hide_a_proven_alternative() {
    let ratio = SharingCondition::Ratio {
        uploaded: 7,
        downloaded: 5,
    };
    let absolute = SharingCondition::UploadedBytes(7);
    let time = SharingCondition::ActiveMillis(42);
    let exact = totals(SharingGaps::default());
    let gap = totals(SharingGaps {
        download: true,
        ..Default::default()
    });
    let check = |terms: &[_], sample| {
        stopped(
            &SharingGoal::any(terms).expect("goal"),
            Some(sample),
            Some(Completion::Incomplete),
        )
    };
    for term in [ratio, absolute, time] {
        assert_eq!(check(&[term], exact), Some(UploadState::Reached(term)));
    }
    assert_eq!(gap.ratio(), None);
    assert_eq!(check(&[ratio], gap), Some(UploadState::HoldForRatio));
    assert_eq!(
        check(&[ratio, absolute], gap),
        Some(UploadState::Reached(absolute))
    );
    let all = SharingGoal::all(&[time, absolute, ratio]).expect("all");
    assert_eq!(
        stopped(&all, Some(exact), None),
        Some(UploadState::AllReached)
    );
    assert_eq!(
        stopped(&all, Some(gap), None),
        Some(UploadState::HoldForRatio)
    );
    assert_eq!(stopped(&all, None, None), None);
}

#[test]
fn a_delayed_observation_cannot_report_active_after_a_policy_change_or_traffic_expiry() {
    use crate::{
        TaskBlocker,
        coordinator::Report,
        session::{Hold, Observation, RouteFact},
    };
    use std::time::{Duration, Instant};
    let (_, task, binding) = fixture::confirmed(1);
    let now = Instant::now();
    let mut observation = Observation::transferring(&task, binding, now);
    observation.sharing = true;
    let report = Report::Live(Hold::default(), RouteFact::Active(None), observation);
    let mut row = TaskView::recorded(crate::Projection::from_task(
        &task,
        std::num::NonZeroU64::MIN,
    ));
    row.status = super::super::reason::status(&task, report.clone(), now);
    let policy = SharingIntent::new(&SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS));
    assert_eq!(row.upload_state(), UploadState::Disabled);
    row.status.sharing.intent = policy;
    assert_eq!(row.upload_state(), UploadState::Active);
    row.status.activity = Activity::Blocked(TaskBlocker::Files);
    assert_eq!(row.upload_state(), UploadState::Blocked(TaskBlocker::Files));
    row.status = super::super::reason::status(&task, report, now + Duration::from_secs(3));
    row.status.sharing.intent = policy;
    assert_eq!(row.upload_state(), UploadState::Pending);
    let totals = row.status.sharing.totals.expect("retain counters");
    assert_eq!(totals.ratio(), Some((128, 8192)));
}
