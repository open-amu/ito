//! A replacement without an acknowledged writer can only inventory the
//! old grant. No network setting proves whether the writer exited.

mod traffic;

use super::*;
use crate::{TaskAction, fixture};
use ito_domain::{Attempt, CreateAttempt};

#[test]
fn an_uncertain_grant_without_a_writer_reports_the_missing_exit_across_intent_changes() {
    let (_temp, client, _) = fixture::unscheduled();
    let receipt = fixture::add(&client, 2);
    let task = client.task(receipt.task).expect("ready");
    let attempt = CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let sent = task.dispatch(attempt).expect("grant");
    let unknown = sent.mark_uncertain(attempt).expect("no receipt");
    let paused = unknown
        .pause(receipt.task, receipt.control_version)
        .expect("pause");
    let (removed, _) = unknown
        .remove(receipt.task, receipt.control_version)
        .expect("remove");
    assert_eq!(local_reason(&task, Hold::default()), None);
    for current in [unknown, paused, removed] {
        assert!(current.writers().bindings().next().is_none());
        assert_eq!(
            local_reason(&current, Hold::default()),
            Some(TaskBlocker::ExitProof)
        );
        assert_eq!(
            local_reason(
                &current,
                Hold::Space(current.control_version(), Local::Clear)
            ),
            Some(TaskBlocker::DiskFull)
        );
        assert!(!current.is_released());
    }
    assert_eq!(TaskBlocker::ExitProof.action(), TaskAction::VerifyExit);
    assert_eq!(TaskBlocker::DiskFull.action(), TaskAction::FreeSpace);
    client.shared.stop();
    client.shared.announcers.join().expect("join");
}

#[test]
fn a_pause_settles_after_creation_was_rejected_but_not_while_delivery_is_unresolved() {
    let (_temp, client, row) = fixture::unscheduled();
    let ready = client.task(row.task).expect("ready");
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let sent = ready.dispatch(attempt).expect("dispatch");
    let uncertain = sent.mark_uncertain(attempt).expect("no reply");
    let rejected = sent
        .reject_create(ito_domain::CreateRejection {
            attempt,
            reason: ito_domain::RejectionCode::new(1).expect("reason"),
        })
        .expect("refusal");
    for (task, expected) in [
        (ready, Activity::Idle),
        (sent, Activity::Stopping),
        (uncertain, Activity::Stopping),
        (rejected, Activity::Idle),
    ] {
        let paused = task.pause(row.task, task.control_version()).expect("pause");
        assert!(paused.writers().is_empty());
        assert_eq!(inactive(&paused), expected, "{:?}", paused.creation());
    }
    client.shared.stop();
    client.shared.announcers.join().expect("join");
}

#[test]
fn a_pending_driver_recommends_waiting_for_retry() {
    let pending = ProfileError::Driver(ito_libtorrent::DriverError::Pending);
    let (_temp, client, row) = fixture::unscheduled();
    let task = client.task(row.task).expect("ready");
    assert_eq!(
        waiting(task.desired(), Parked::Failed(pending)),
        Activity::Waiting(WaitReason::Retry)
    );
    client.shared.stop();
    client.shared.announcers.join().expect("join");
}

#[test]
fn a_tracker_failure_and_a_countdown_can_coexist_with_a_transfer() {
    use std::time::Duration;
    let now = Instant::now();
    let active = |result| RouteFact::Active(Some(result));
    assert_eq!(discovery(RouteFact::Pending, now), Discovery::Off);
    assert_eq!(discovery(RouteFact::Active(None), now), Discovery::Active);
    for (answer, issue, action) in [
        (
            AnnounceResult::Failed,
            DiscoveryIssue::Site,
            TaskAction::Wait,
        ),
        (
            AnnounceResult::Keys,
            DiscoveryIssue::Keys,
            TaskAction::UnlockKeys,
        ),
        (
            AnnounceResult::Trust,
            DiscoveryIssue::Trust,
            TaskAction::CheckTrust,
        ),
    ] {
        assert_eq!(discovery(active(answer), now), Discovery::Failed(issue));
        assert_eq!(issue.action(), action);
        assert_eq!(network(active(answer)), None);
    }
    let until = now + Duration::from_secs(3);
    let waiting = active(AnnounceResult::Waiting(until));
    assert_eq!(
        discovery(waiting, now + Duration::from_secs(2)),
        Discovery::Waiting(Duration::from_secs(1))
    );
    assert_eq!(discovery(waiting, until), Discovery::Active);
}

#[test]
fn the_current_writer_must_confirm_pause_and_verify_before_sharing() {
    use ito_domain::CheckpointSerial;
    use ito_runtime::VerifiedBytes;
    let (selected, running, writer) = fixture::confirmed(1);
    let route = RouteFact::Active(Some(AnnounceResult::Failed));
    let mut facts = Observation {
        execution: running.execution().id,
        network: None,
        listening: Listening::Off,
        families: None,
        flow: None,
        checking: None,
        sharing: false,
        pending: false,
    };
    let activity = |task: &Task, observation| live(task, Hold::default(), route, observation);
    assert_eq!(activity(&selected, facts.clone()), Activity::Starting);
    assert_eq!(activity(&running, facts.clone()), Activity::Transferring);
    let bytes = VerifiedBytes {
        bytes: 0,
        wanted: 1,
    };
    assert_eq!(
        activity(
            &running,
            Observation {
                checking: Some(bytes),
                ..facts.clone()
            }
        ),
        Activity::Checking(bytes)
    );
    assert_eq!(
        waiting(running.desired(), Parked::Capacity),
        Activity::Waiting(WaitReason::Capacity)
    );
    assert_eq!(
        waiting(running.desired(), Parked::Files),
        Activity::Blocked(TaskBlocker::Files)
    );
    let done = running
        .checkpoint(
            writer,
            running.confirmed_selection().expect("confirmed"),
            CheckpointSerial::new(1).expect("serial"),
            ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("seal");
    assert_eq!(activity(&done, facts.clone()), Activity::Idle);
    facts.sharing = true;
    assert_eq!(activity(&done, facts.clone()), Activity::Sharing);
    let requested = done
        .pause(done.execution().task, done.control_version())
        .expect("pause");
    assert_eq!(activity(&requested, facts.clone()), Activity::Stopping);
    let paused = requested
        .observed_pause(writer, true)
        .expect("pause confirmed");
    assert_eq!(
        activity(
            &paused,
            Observation {
                pending: true,
                ..facts.clone()
            }
        ),
        Activity::Stopping
    );
    assert_eq!(activity(&paused, facts.clone()), Activity::Idle);
}

#[test]
fn a_completed_writers_active_upload_cannot_survive_a_new_network_version() {
    use ito_domain::{
        CheckpointSerial, NetworkCapabilities, NetworkCapability, NetworkContext, NetworkLimits,
        NetworkSettings, SelectionProgress, SharingGoal, SharingPolicy, SourcePrivacy,
    };
    use ito_ports::sharing::SharingIntent;
    use std::sync::Arc;

    let (_, running, writer) = fixture::confirmed(1);
    let done = running
        .checkpoint(
            writer,
            running.confirmed_selection().expect("choice"),
            CheckpointSerial::new(1).expect("serial"),
            SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("seal");
    let (_temp, client, _) = fixture::unscheduled();
    let shared = &client.shared;
    let network =
        ito_runtime::Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
    )
    .expect("transport");
    let open = network
        .configure(
            &network.policy().expect("current"),
            settings,
            Default::default(),
        )
        .expect("confirm");
    *shared.network.lock().expect("policy") = Some(open.clone());
    let now = Instant::now();
    let mut observation = Observation::transferring(&done, writer, now);
    let sample = &mut Arc::make_mut(observation.flow.as_mut().expect("flow")).sample;
    sample.progress = done.progress().expect("sealed");
    Arc::make_mut(&mut sample.files)[0].verified_bytes = Some(1);
    observation.sharing = true;
    observation.network = Some(open.policy().evaluate(NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        output_authorized: true,
        privacy: SourcePrivacy::Public,
    }));
    let report = Report::Live(Hold::default(), RouteFact::Active(None), observation);
    let mut row = TaskView::recorded(Projection::from_task(&done, std::num::NonZeroU64::MIN));
    row.status = status(&done, report, now);
    row.status.sharing.intent = SharingIntent::new(&SharingPolicy::Always(SharingGoal::CONTINUOUS));
    current_network(shared, std::slice::from_mut(&mut row));
    assert_eq!(row.status.activity, Activity::Sharing);
    assert_eq!(row.status.sharing.state, UploadState::Active);
    let totals = row.status.sharing.totals.expect("measured");
    let closed = network
        .configure(&open, NetworkSettings::CLOSED, Default::default())
        .expect("close");
    *shared.network.lock().expect("policy") = Some(closed);
    current_network(shared, std::slice::from_mut(&mut row));
    assert_eq!(row.status.network, None);
    assert_eq!(row.status.discovery, Discovery::Off);
    assert_eq!(row.status.sharing.state, UploadState::Pending);
    assert_eq!(row.status.activity, Activity::Starting);
    assert_eq!(row.status.sharing.totals, Some(totals));
    shared.stop();
    shared.announcers.join().expect("join");
}
