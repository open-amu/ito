//! A completed task can wait for a reader without a live session. Losing
//! its control version or releasing the claim must discard that demand.

mod reader;
mod sharing;

use super::*;
use crate::{coordinator::Signal, playback::Demand};
use ito_domain::{
    Completion, Desired, Download, ExecutionId, InstanceEpoch, InstanceId, OutputId, Session,
    SourceId,
};
use std::time::{Duration, Instant};

fn ready() -> Task {
    Task::new(
        TaskId::new(1).expect("task"),
        ExecutionId::new(1).expect("execution"),
        Session {
            instance: InstanceId::new(1).expect("instance"),
            epoch: InstanceEpoch::new(1).expect("first session"),
        },
        Download {
            source: SourceId::new(1).expect("source"),
            output: OutputId::new(1).expect("output"),
        },
    )
}

fn register(task: &Task) -> (Task, ito_domain::Binding) {
    use ito_domain::{Attempt, Binding, BindingId, CreateAttempt};
    let writer = Binding {
        id: BindingId::new(1).expect("binding"),
        attempt: CreateAttempt {
            execution: task.execution(),
            number: Attempt::new(1).expect("attempt"),
        },
    };
    let task = task.dispatch(writer.attempt).expect("dispatch");
    (task.bind(writer).expect("bound").0, writer)
}

#[test]
fn only_a_confirmed_pause_can_yield_and_a_new_command_cancels_the_request() {
    let signal = Signal::new();
    let (running, writer) = register(&ready());
    let task_id = running.execution().task;
    let requested = running
        .pause(task_id, running.control_version())
        .expect("pause");
    let complete = Some(Completion::WantedOnly);
    signal.publish(
        &requested,
        Hold::default()
            .idle(&requested, complete)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_none());
    let paused = requested
        .observed_pause(writer, true)
        .expect("pause observed");
    signal.publish(
        &paused,
        Hold::default()
            .idle(&paused, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_some());
    assert!(signal.current(&paused) && Hold::default().idle(&paused, None));
    assert!(!(signal.current(&requested) && Hold::default().idle(&requested, None)));
    let resumed = paused
        .resume(task_id, paused.control_version())
        .expect("resume");
    assert!(!(signal.current(&resumed) && Hold::default().idle(&resumed, complete)));
    let removed = paused
        .remove(task_id, paused.control_version())
        .expect("remove")
        .0;
    assert!(!(signal.current(&removed) && Hold::default().idle(&removed, None)));
    signal.publish(
        &paused,
        Hold::default()
            .idle(&paused, complete)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    let demand = Demand::default();
    let now = Instant::now();
    assert!(demand.request_reader(&paused, now));
    let eligible = signal.eligible().expect("paused writer");
    assert!(demand.pending(task_id, eligible, now));
    assert!(demand.reader_pending(&paused, now));
}

fn scanning(execution_number: u64) -> (Task, ito_domain::Binding, ito_domain::Selection) {
    use ito_domain::{
        FileId, FileManifest, Generation, LayoutEntry, ManifestId, Revision, Selection,
    };
    let initial = ready();
    let mut next = initial.execution();
    next.generation = Generation::new(2).expect("generation");
    next.id = ExecutionId::new(execution_number).expect("successor");
    next.session.epoch = InstanceEpoch::new(2).expect("successor");
    let manifest_id = ManifestId::new(1).expect("manifest");
    let file_id = FileId::new(1).expect("file");
    let layout = FileManifest::new(
        manifest_id,
        4,
        &[LayoutEntry::Payload { file_id, bytes: 1 }],
    )
    .expect("one file");
    let selection = Selection::new(&layout, manifest_id, &[file_id]).expect("selected");
    let proof = selection
        .confirm(&layout, selection.selection_version(), &[true])
        .expect("readback");
    let task = Task::rebuild_retirement(
        initial.download(),
        next,
        Revision::new(5).expect("retired"),
        Desired::Run,
        Some(manifest_id),
    )
    .expect("successor");
    let (bound, writer) = register(&task);
    let held = bound.observed_pause(writer, true).expect("restart barrier");
    let selected = held
        .confirm_selection(writer, &proof)
        .expect("selection")
        .expect("confirmation");
    (selected, writer, selection)
}

#[test]
fn a_pause_during_recheck_cannot_yield_until_the_new_writer_has_sealed() {
    use ito_domain::CheckpointSerial;
    let signal = Signal::new();
    let (selected, writer, selection) = scanning(2);
    let next = selected.execution();
    let requested = selected
        .pause(next.task, selected.control_version())
        .expect("pause");
    assert!(requested.rechecking());
    signal.publish(
        &requested,
        Hold::default()
            .idle(&requested, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_none());
    let verified = requested
        .checkpoint(
            writer,
            selection.key(),
            CheckpointSerial::new(1).expect("first"),
            ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("verified");
    signal.publish(
        &verified,
        Hold::default()
            .idle(&verified, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_some());
    assert!(!(signal.current(&requested) && Hold::default().idle(&requested, None)));
    assert!(signal.current(&verified) && Hold::default().idle(&verified, None));
}

#[test]
fn a_failed_scan_can_yield_but_cannot_evict_the_next_active_recheck() {
    let signal = Signal::new();
    let (scanned, _, _) = scanning(2);
    let task_id = scanned.execution().task;
    for hold in [
        Hold::default(),
        Hold::Normal(Local::Files),
        Hold::Normal(Local::Announcer),
    ] {
        signal.publish(
            &scanned,
            hold.idle(&scanned, None)
                .then_some(ito_engine::drive::queue::YieldOrder::Idle),
        );
        assert!(signal.eligible().is_none());
    }
    let failed = Hold::Normal(Local::Metainfo);
    signal.publish(
        &scanned,
        failed
            .idle(&scanned, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_some());
    assert!(signal.current(&scanned) && failed.idle(&scanned, None));
    let (later, _, _) = scanning(3);
    assert_eq!(later.control_version(), scanned.control_version());
    assert!(!(signal.current(&later) && failed.idle(&later, None)));
    let paused = scanned
        .pause(task_id, scanned.control_version())
        .expect("pause");
    assert!(!(signal.current(&paused) && failed.idle(&paused, None)));
    signal.publish(
        &paused,
        failed
            .idle(&paused, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.current(&paused) && failed.idle(&paused, None));
    signal.publish(
        &paused,
        Hold::default()
            .idle(&paused, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_none());
}

#[test]
fn a_blocked_running_choice_can_yield_only_until_the_files_return_or_the_intent_changes() {
    use ito_domain::CheckpointSerial;
    let signal = Signal::new();
    let (scanned, writer, selection) = scanning(2);
    let task_id = scanned.execution().task;
    let running = scanned
        .checkpoint(
            writer,
            selection.key(),
            CheckpointSerial::new(1).expect("first"),
            ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("complete"),
        )
        .expect("verified")
        .observed_pause(writer, false)
        .expect("resume");
    let files = Hold::Normal(Local::Files);
    for hold in [
        Hold::default(),
        Hold::Normal(Local::Announcer),
        Hold::Space(running.control_version(), Local::Clear),
    ] {
        signal.publish(
            &running,
            hold.idle(&running, Some(Completion::Incomplete))
                .then_some(ito_engine::drive::queue::YieldOrder::Idle),
        );
        assert!(signal.eligible().is_none());
    }
    signal.publish(
        &running,
        files
            .idle(&running, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_some());
    assert!(signal.current(&running) && files.idle(&running, None));
    assert!(!(signal.current(&running) && Hold::default().idle(&running, None)));
    let paused = running
        .pause(task_id, running.control_version())
        .expect("pause");
    assert!(!(signal.current(&paused) && files.idle(&paused, None)));
    let requested = paused
        .select(
            task_id,
            paused.control_version(),
            &selection.for_recheck(selection.key()).expect("next"),
        )
        .expect("pending");
    signal.publish(
        &requested,
        files
            .idle(&requested, None)
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_none());
    signal.publish(
        &running,
        Hold::default()
            .idle(&running, Some(Completion::Incomplete))
            .then_some(ito_engine::drive::queue::YieldOrder::Idle),
    );
    assert!(signal.eligible().is_none());
}

#[test]
fn retrying_a_parked_successor_retains_the_file_blocker_until_its_intent_changes() {
    let reports = Parking::default();
    let (previous, _, _) = scanning(2);
    let mut next = previous.execution();
    next.generation = ito_domain::Generation::new(3).expect("generation");
    next.session.epoch = InstanceEpoch::new(3).expect("next session");
    next.id = ExecutionId::new(3).expect("next execution");
    let parked = previous
        .retire(next, ito_domain::RetirementCompletion::Preserve)
        .expect("parked");
    let files = Report::Waiting(Parked::Files);
    let retry = Report::Waiting(Parked::Retry);
    reports.set(&previous, files.clone());
    reports.set(&parked, retry.clone());
    assert_eq!(reports.get(&parked), files);
    let changed = parked
        .pause(next.task, parked.control_version())
        .expect("pause");
    reports.set(&changed, retry.clone());
    assert_eq!(reports.get(&changed), retry);
}

#[test]
fn capacity_reports_do_not_renew_reader_demand() {
    let reports = Parking::default();
    let task = ready();
    let task_id = task.execution().task;
    let start = Instant::now();
    let demand = Demand::default();
    reports.set(&task, Report::Idle);
    assert!(demand.request_reader(&task, start));
    assert!(!demand.request_reader(&task, start + Duration::from_secs(1)));
    reports.set(&task, Report::Waiting(Parked::Capacity));
    assert_eq!(reports.get(&task), Report::Waiting(Parked::Capacity));
    assert!(demand.reader_pending(&task, start + Duration::from_secs(29)));
    assert!(!demand.reader_pending(&task, start + Duration::from_secs(30)));
    assert!(demand.request_reader(&task, start + Duration::from_secs(31)));
    demand.reader_opened(
        task_id,
        task.control_version(),
        ito_domain::FileId::new(1).expect("file"),
    );
    assert!(!demand.reader_pending(&task, start + Duration::from_secs(32)));
}

#[test]
fn newer_intent_cancels_pending_playback_and_release_forgets_the_report() {
    let reports = Parking::default();
    let task = ready();
    let task_id = task.execution().task;
    let now = Instant::now();
    let demand = Demand::default();
    reports.set(&task, Report::Idle);
    assert!(demand.request_reader(&task, now));
    let (removed, _) = task
        .remove(task_id, task.control_version())
        .expect("remove");
    // The next client can arrive before the coordinator publishes a new report.
    assert!(!demand.reader_pending(&removed, now));
    reports.set(&removed, Report::Waiting(Parked::Files));
    assert!(!demand.reader_pending(&removed, now));
    assert_eq!(reports.get(&task), Report::Idle);
    assert_eq!(reports.get(&removed), Report::Waiting(Parked::Files));
    demand.forget(task_id);
    reports.forget(task_id);
    assert!(reports.0.lock().expect("reports").is_empty());
}

#[test]
fn long_rechecks_cannot_erase_failures_of_the_same_intent() {
    let task = ready();
    let start = Instant::now();
    for period in [30_u64, 60, 600] {
        let reports = Parking::default();
        let at = |round: u64| start + Duration::from_secs(round * period);
        for (round, delay) in [(0, 1), (1, 2)] {
            reports.damaged(&task, at(round));
            let retry = reports.get(&task);
            let due = at(round) + Duration::from_secs(delay);
            assert!(retry.refused(&task, due - Duration::from_millis(1)));
            assert!(!retry.refused(&task, due));
            reports.set(&task, Report::Waiting(Parked::Capacity));
            reports.set(&task, Report::Idle);
        }
        reports.damaged(&task, at(2));
        assert_eq!(
            reports.get(&task),
            Report::Waiting(Parked::Damaged),
            "{period}s"
        );
    }
}

#[test]
fn a_suspended_intent_requires_a_new_command_even_after_a_long_wait() {
    let reports = Parking::default();
    let task = ready();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    for second in [0, 1, 3] {
        reports.damaged(&task, at(second));
    }
    let blocked = Report::Waiting(Parked::Damaged);
    assert_eq!(reports.get(&task), blocked);
    assert!(blocked.refused(&task, at(180)));
    reports.set(&task, Report::Waiting(Parked::Retry));
    reports.set(&task, Report::Idle);
    assert_eq!(reports.get(&task), blocked);
    let paused = task
        .pause(task.execution().task, task.control_version())
        .expect("new intent");
    assert_eq!(reports.get(&paused), Report::Idle);
    for second in [91, 92] {
        reports.damaged(&paused, at(second));
        assert!(matches!(
            reports.get(&paused),
            Report::Waiting(Parked::Recheck { .. })
        ));
    }
    reports.lost_worker(task.execution().task, Some(&paused));
    reports.damaged(&paused, at(93));
    assert_eq!(reports.get(&paused), Report::LostWorker);
    reports.forget(task.execution().task);
    assert_eq!(reports.get(&paused), Report::Idle);
}

#[test]
fn a_repaired_writer_earns_fresh_retries_only_after_a_continuous_healthy_minute() {
    let task = ready();
    let reports = Parking::default();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    reports.damaged(&task, start);
    // Long check, then incomplete repairs, a sampling gap and a fresh
    // run just short of a minute still leave the first failure charged.
    for second in 600..=660 {
        reports.sampled(&task, false, at(second));
    }
    reports.sampled(&task, true, at(661));
    for second in 700..=759 {
        reports.sampled(&task, true, at(second));
    }
    reports.damaged(&task, at(760));
    assert_eq!(
        reports.get(&task),
        Report::Waiting(Parked::Recheck {
            since: at(760),
            delay: Duration::from_secs(2),
        })
    );
    for second in 900..=960 {
        reports.sampled(&task, true, at(second));
    }
    reports.damaged(&task, at(961));
    assert_eq!(
        reports.get(&task),
        Report::Waiting(Parked::Recheck {
            since: at(961),
            delay: Duration::from_secs(1),
        })
    );
}

#[test]
fn space_retries_belong_only_to_the_reported_writer_and_coalesce_before_consumption() {
    let reports = Parking::default();
    let (task, _) = register(&ready());
    let writer = task.execution();
    let control_version = task.control_version();
    let space = |id| {
        Report::Live(
            Hold::Space(control_version, Local::Files),
            RouteFact::Pending,
            Observation {
                execution: id,
                network: None,
                listening: crate::Listening::Off,
                families: None,
                flow: None,
                checking: None,
                sharing: false,
                pending: false,
            },
        )
    };
    reports.set(
        &task,
        space(ExecutionId::new(writer.id.get() + 1).expect("different writer")),
    );
    assert!(!reports.retry(&task));
    reports.set(&task, space(writer.id));
    assert!(reports.retry(&task));
    assert!(!reports.retry(&task));
    reports.set(&task, space(writer.id));
    assert!(reports.take_retry(&task));
    assert!(!reports.take_retry(&task));
    reports.set(&task, space(writer.id));
    assert!(reports.retry(&task));
    let paused = task.pause(writer.task, control_version).expect("pause");
    assert!(!reports.retry(&paused));
    assert!(!reports.take_retry(&paused));
    reports.set(&paused, Report::Idle);
    assert!(!reports.take_retry(&task));
    reports.lost_worker(writer.task, Some(&task));
    assert!(!reports.retry(&task));
}
