//! Progress and totals survive a stalled writer. Neither another status
//! publication nor a late subscription read refreshes a transfer sample.

use super::*;
use crate::status::Recent;
use ito_runtime::VerifiedBytes;
use std::time::Duration;

fn traffic(received: u64, sent: u64, peers: Option<u32>) -> Traffic {
    Traffic {
        download_bytes_per_second: received,
        upload_bytes_per_second: sent,
        peers,
    }
}

#[test]
fn a_missing_file_or_full_disk_hides_even_fresh_rates_and_peer_counts() {
    let (_, task, writer) = fixture::confirmed(1);
    let now = Instant::now();
    let observation = Observation::transferring(&task, writer, now);
    let mut recent = Recent::default();
    for (hold, reason) in [
        (Hold::Normal(Local::Files), TaskBlocker::Files),
        (
            Hold::Space(task.control_version(), Local::Clear),
            TaskBlocker::DiskFull,
        ),
    ] {
        let report = Report::Live(hold, RouteFact::Active(None), observation.clone());
        let direct = status(&task, report.clone(), now);
        recent.publish(&task, report, now);
        let update = recent.since(&mut 0)[0].at(now);
        assert_eq!(direct, update);
        assert_eq!(direct.activity, Activity::Blocked(reason));
        assert_eq!(
            direct.verified,
            Some(VerifiedBytes {
                bytes: 0,
                wanted: 1
            })
        );
        assert_eq!(direct.traffic, Some(traffic(0, 0, None)));
        let totals = direct.sharing.totals.expect("counters");
        assert_eq!(
            (totals.downloaded_bytes(), totals.uploaded_bytes()),
            (8192, 128)
        );
    }
}

#[test]
fn rates_expire_from_the_original_sample_on_both_queries_and_delayed_delivery() {
    let (_, task, writer) = fixture::confirmed(1);
    let sampled = Instant::now();
    let observation = Observation::transferring(&task, writer, sampled);
    let mut recent = Recent::default();
    recent.publish(
        &task,
        Report::Live(Hold::default(), RouteFact::Pending, observation.clone()),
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
        let delayed = latest.at(now);
        assert_eq!(direct.traffic, Some(expected));
        assert_eq!(delayed.traffic, Some(expected));
        assert_eq!(
            direct.discovery,
            Discovery::Waiting(until.duration_since(now))
        );
        assert_eq!(direct, delayed);
    }
}

#[test]
fn a_pause_keeps_the_newer_sample_until_the_writer_seals_it() {
    use crate::coordinator::Parking;
    use ito_domain::CheckpointSerial;
    let (_, task, writer) = fixture::confirmed(100);
    let key = task.confirmed_selection().expect("selection");
    let running = task
        .checkpoint(
            writer,
            key,
            CheckpointSerial::new(1).expect("serial"),
            ito_domain::SelectionProgress::new(Completion::Incomplete, 38, 100).expect("record"),
        )
        .expect("seal");
    let now = Instant::now();
    let mut observation = Observation::transferring(&running, writer, now);
    let newer = VerifiedBytes {
        bytes: 40,
        wanted: 100,
    };
    std::sync::Arc::make_mut(observation.flow.as_mut().expect("sample"))
        .sample
        .progress =
        ito_domain::SelectionProgress::new(Completion::Incomplete, 40, 100).expect("live");
    let parking = Parking::default();
    parking.set(
        &running,
        Report::Live(
            Hold::default(),
            RouteFact::Active(None),
            observation.clone(),
        ),
    );
    let read = |task| status(task, parking.get(task), now);
    assert_eq!(read(&running).verified, Some(newer));
    let paused = running
        .pause(running.execution().task, running.control_version())
        .expect("pause");
    assert_eq!(read(&paused).traffic, None);
    assert_eq!(read(&paused).verified, Some(newer));
    let stopped = paused.observed_pause(writer, true).expect("stopped");
    let sealed = stopped
        .checkpoint(
            writer,
            key,
            CheckpointSerial::new(2).expect("next"),
            ito_domain::SelectionProgress::new(Completion::Incomplete, 40, 100).expect("sealed"),
        )
        .expect("pause seal");
    let crossing = crate::status::read_view(&parking, paused.execution().task, || {
        let record = crate::Projection::from_task(&paused, std::num::NonZeroU64::MIN);
        // The store has already returned the paused 38/100 snapshot when
        // the writer seals 40/100 and removes its report.
        parking.set(&sealed, Report::Idle);
        Ok((paused.clone(), record))
    })
    .expect("pause crosses a seal");
    assert_eq!(crossing.status.verified, Some(newer));
    assert_eq!(crossing.status.traffic, None);
    for stage in [&paused, &stopped, &sealed] {
        parking.set(
            stage,
            Report::Live(Hold::default(), RouteFact::Pending, observation.clone()),
        );
        let current = read(stage);
        assert_eq!(current.traffic, None);
        assert_eq!(current.verified, Some(newer));
        let update = parking.recent().since(&mut 0)[0].at(now);
        assert_eq!(update, current);
    }
    parking.set(&sealed, Report::Idle);
    assert_eq!(read(&sealed).verified, Some(newer));
    assert_eq!(
        parking.recent().since(&mut 0)[0].at(now).verified,
        Some(newer)
    );
}

#[test]
fn a_new_seal_replaces_the_old_picker_even_before_the_next_report() {
    let (_, task, writer) = fixture::confirmed(100);
    let now = Instant::now();
    let report = Report::Live(
        Hold::default(),
        RouteFact::Pending,
        Observation::transferring(&task, writer, now),
    );
    let sealed = task
        .checkpoint(
            writer,
            task.confirmed_selection().expect("selected"),
            ito_domain::CheckpointSerial::new(1).expect("serial"),
            ito_domain::SelectionProgress::new(Completion::Incomplete, 23, 100).expect("seal"),
        )
        .expect("saved");
    assert_eq!(
        status(&sealed, report, now).verified,
        Some(VerifiedBytes {
            bytes: 23,
            wanted: 100
        })
    );
}
