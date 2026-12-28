//! Progress and totals survive a stalled writer. Neither another status
//! publication nor a late subscription read refreshes a transfer sample.

use super::*;
use crate::status::Recent;
use ito_runtime::VerifiedBytes;
use std::time::Duration;

fn traffic(received: u64, sent: u64, peers: Option<u32>) -> Traffic {
    Traffic {
        downloaded_bytes: 8192,
        uploaded_bytes: 128,
        download_bytes_per_second: received,
        upload_bytes_per_second: sent,
        peers,
    }
}

#[test]
fn a_missing_file_or_full_disk_hides_even_fresh_rates_and_peer_counts() {
    let (_, task, _) = confirmed();
    let now = Instant::now();
    let observation = Observation::transferring(task.execution().id, now);
    let mut recent = Recent::default();
    for (hold, reason) in [
        (Hold::Normal(Local::Files), TaskBlocker::Files),
        (
            Hold::Space(task.control_version(), Local::Clear),
            TaskBlocker::DiskFull,
        ),
    ] {
        let report = Report::Live(hold, RouteFact::Active(None), observation);
        let direct = status(&task, report.clone(), now);
        recent.publish(&task, report, now);
        let update = recent.since(&mut 0)[0].at(now);
        assert_eq!(direct, update.status);
        assert_eq!(direct.activity, Activity::Blocked(reason));
        assert_eq!(
            direct.verified,
            Some(VerifiedBytes {
                bytes: 0,
                wanted: 1
            })
        );
        assert_eq!(direct.traffic, Some(traffic(0, 0, None)));
    }
}

#[test]
fn rates_expire_from_the_original_sample_on_both_queries_and_delayed_delivery() {
    let (_, task, _) = confirmed();
    let sampled = Instant::now();
    let observation = Observation::transferring(task.execution().id, sampled);
    let mut recent = Recent::default();
    recent.publish(
        &task,
        Report::Live(Hold::default(), RouteFact::Pending, observation),
        sampled,
    );
    let until = sampled + Duration::from_secs(5);
    let route = RouteFact::Active(Some(AnnounceResult::Waiting(until)));
    let changed = Report::Live(Hold::default(), route, observation);
    recent.publish(&task, changed.clone(), sampled + Duration::from_secs(2));
    let latest = recent.since(&mut 0)[0];
    for (elapsed, expected) in [
        (2999, traffic(1024, 64, Some(2))),
        (3000, traffic(0, 0, None)),
    ] {
        let now = sampled + Duration::from_millis(elapsed);
        let direct = status(&task, changed.clone(), now);
        let delayed = latest.at(now).status;
        assert_eq!(direct.traffic, Some(expected));
        assert_eq!(delayed.traffic, Some(expected));
        assert_eq!(
            direct.discovery,
            Discovery::Waiting(until.duration_since(now))
        );
        assert_eq!(direct, delayed);
    }
}
