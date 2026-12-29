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
        waiting(&task, Parked::Failed(pending)),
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

fn confirmed() -> (Task, Task, ito_domain::Binding) {
    use ito_domain::{
        Binding, BindingId, FileId, FileManifest, LayoutEntry, ManifestId, Selection,
    };
    let (_temp, client, row) = fixture::unscheduled();
    let task = client.task(row.task).expect("ready");
    let attempt = CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let writer = Binding {
        id: BindingId::new(1).expect("binding"),
        attempt,
    };
    let bound = task
        .dispatch(attempt)
        .expect("dispatch")
        .bind(writer)
        .expect("binding")
        .0;
    let file_id = FileId::new(1).expect("file");
    let id = ManifestId::new(1).expect("manifest");
    let layout =
        FileManifest::new(id, 4, &[LayoutEntry::Payload { file_id, bytes: 1 }]).expect("layout");
    let choice = Selection::new(&layout, id, &[file_id]).expect("selected");
    let selected = bound
        .select(row.task, bound.control_version(), &choice)
        .expect("choice");
    let proof = choice
        .confirm(&layout, choice.selection_version(), &[true])
        .expect("selection");
    let running = selected
        .confirm_selection(writer, &proof)
        .expect("writer")
        .expect("confirmed");
    client.shared.stop();
    client.shared.announcers.join().expect("join");
    (selected, running, writer)
}

#[test]
fn the_current_writer_must_confirm_pause_and_verify_before_sharing() {
    use ito_domain::CheckpointSerial;
    use ito_runtime::VerifiedBytes;
    let (selected, running, writer) = confirmed();
    let route = RouteFact::Active(Some(AnnounceResult::Failed));
    let mut facts = Observation {
        execution: running.execution().id,
        flow: None,
        checking: None,
        sharing: false,
        pending: false,
    };
    let activity = |task: &Task, observation| live(task, Hold::default(), route, observation);
    assert_eq!(activity(&selected, facts), Activity::Starting);
    assert_eq!(activity(&running, facts), Activity::Transferring);
    let bytes = VerifiedBytes {
        bytes: 0,
        wanted: 1,
    };
    assert_eq!(
        activity(
            &running,
            Observation {
                checking: Some(bytes),
                ..facts
            }
        ),
        Activity::Checking(bytes)
    );
    assert_eq!(
        waiting(&running, Parked::Capacity),
        Activity::Waiting(WaitReason::Capacity)
    );
    assert_eq!(
        waiting(&running, Parked::Files),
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
    assert_eq!(activity(&done, facts), Activity::Idle);
    facts.sharing = true;
    assert_eq!(activity(&done, facts), Activity::Sharing);
    let requested = done
        .pause(done.execution().task, done.control_version())
        .expect("pause");
    assert_eq!(activity(&requested, facts), Activity::Stopping);
    let paused = requested
        .observed_pause(writer, true)
        .expect("pause confirmed");
    assert_eq!(
        activity(
            &paused,
            Observation {
                pending: true,
                ..facts
            }
        ),
        Activity::Stopping
    );
    assert_eq!(activity(&paused, facts), Activity::Idle);
}
