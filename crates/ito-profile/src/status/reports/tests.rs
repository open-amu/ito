//! A completed task can wait for a reader without a live session. Losing
//! its control version or releasing the claim must discard that demand.

use super::*;
use ito_domain::{
    Desired, Download, ExecutionId, InstanceEpoch, InstanceId, OutputId, Session, SourceId,
};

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
    let reports = Reports::default();
    let (running, writer) = register(&ready());
    let task_id = running.execution().task;
    let now = Instant::now();
    let requested = running
        .pause(task_id, running.control_version())
        .expect("pause");
    let complete = Some(Completion::WantedOnly);
    reports.set(&requested, None, complete);
    assert!(!reports.can_yield(task_id, now));
    let paused = requested
        .observed_pause(writer, true)
        .expect("pause observed");
    reports.set(&paused, None, None);
    assert!(reports.can_yield(task_id, now));
    assert!(reports.can_yield_current(&paused, None, None, now));
    assert!(!reports.can_yield_current(&requested, None, None, now));
    let resumed = paused
        .resume(task_id, paused.control_version())
        .expect("resume");
    assert!(!reports.can_yield_current(&resumed, None, complete, now));
    let removed = paused
        .remove(task_id, paused.control_version())
        .expect("remove")
        .0;
    assert!(!reports.can_yield_current(&removed, None, None, now));
    reports.set(&paused, None, complete);
    assert!(reports.request_reader(&paused, now));
    assert!(!reports.can_yield(task_id, now));
    assert!(!reports.can_yield_current(&paused, None, complete, now));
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
    let reports = Reports::default();
    let (selected, writer, selection) = scanning(2);
    let next = selected.execution();
    let requested = selected
        .pause(next.task, selected.control_version())
        .expect("pause");
    let now = Instant::now();
    assert!(requested.rechecking());
    reports.set(&requested, None, None);
    assert!(!reports.can_yield(next.task, now));
    let verified = requested
        .checkpoint(
            writer,
            selection.key(),
            CheckpointSerial::new(1).expect("first"),
        )
        .expect("verified");
    reports.set(&verified, None, None);
    assert!(reports.can_yield(next.task, now));
    assert!(!reports.can_yield_current(&requested, None, None, now));
    assert!(reports.can_yield_current(&verified, None, None, now));
}

#[test]
fn a_failed_scan_can_yield_but_cannot_evict_the_next_active_recheck() {
    let reports = Reports::default();
    let (scanned, _, _) = scanning(2);
    let task_id = scanned.execution().task;
    let now = Instant::now();
    for blocker in [None, Some(TaskBlocker::Files), Some(TaskBlocker::Retry)] {
        reports.set(&scanned, blocker, None);
        assert!(!reports.can_yield(task_id, now));
    }
    let failed = Some(TaskBlocker::MetainfoUnconfirmed);
    reports.set(&scanned, failed, None);
    assert!(reports.can_yield(task_id, now));
    assert!(reports.can_yield_current(&scanned, failed, None, now));
    let (later, _, _) = scanning(3);
    assert_eq!(later.control_version(), scanned.control_version());
    assert!(!reports.can_yield_current(&later, failed, None, now));
    let paused = scanned
        .pause(task_id, scanned.control_version())
        .expect("pause");
    assert!(!reports.can_yield_current(&paused, failed, None, now));
    reports.set(&paused, failed, None);
    assert!(reports.can_yield_current(&paused, failed, None, now));
    reports.set(&paused, None, None);
    assert!(!reports.can_yield(task_id, now));
}

#[test]
fn a_blocked_running_choice_can_yield_only_until_the_files_return_or_the_intent_changes() {
    use ito_domain::CheckpointSerial;
    let reports = Reports::default();
    let (scanned, writer, selection) = scanning(2);
    let task_id = scanned.execution().task;
    let now = Instant::now();
    let running = scanned
        .checkpoint(
            writer,
            selection.key(),
            CheckpointSerial::new(1).expect("first"),
        )
        .expect("verified")
        .observed_pause(writer, false)
        .expect("resume");
    let files = Some(TaskBlocker::Files);
    for reason in [None, Some(TaskBlocker::Retry), Some(TaskBlocker::Backend)] {
        reports.set(&running, reason, Some(Completion::Incomplete));
        assert!(!reports.can_yield(task_id, now));
    }
    reports.set(&running, files, None);
    assert!(reports.can_yield(task_id, now));
    assert!(reports.can_yield_current(&running, files, None, now));
    assert!(!reports.can_yield_current(&running, None, None, now));
    let paused = running
        .pause(task_id, running.control_version())
        .expect("pause");
    assert!(!reports.can_yield_current(&paused, files, None, now));
    let requested = paused
        .select(
            task_id,
            paused.control_version(),
            &selection.for_recheck(selection.key()).expect("next"),
        )
        .expect("pending");
    reports.set(&requested, files, None);
    assert!(!reports.can_yield(task_id, now));
    reports.set(&running, None, Some(Completion::Incomplete));
    assert!(!reports.can_yield(task_id, now));
}

#[test]
fn retrying_a_parked_successor_retains_the_file_blocker_until_its_intent_changes() {
    let reports = Reports::default();
    let (previous, _, _) = scanning(2);
    let mut next = previous.execution();
    next.generation = ito_domain::Generation::new(3).expect("generation");
    next.session.epoch = InstanceEpoch::new(3).expect("next session");
    next.id = ExecutionId::new(3).expect("next execution");
    let parked = previous.retire(next).expect("parked");
    let files = Some(TaskBlocker::Files);
    let retry = Some(TaskBlocker::Retry);
    reports.set(&previous, files, None);
    reports.set(&parked, retry, None);
    assert_eq!(reports.get(&parked), (files, None));
    let changed = parked
        .pause(next.task, parked.control_version())
        .expect("pause");
    reports.set(&changed, retry, None);
    assert_eq!(reports.get(&changed), (retry, None));
}

#[test]
fn capacity_preserves_the_completion_sample_and_repeated_reader_demand_is_bounded() {
    let reports = Reports::default();
    let task = ready();
    let task_id = task.execution().task;
    let complete = Some(Completion::WantedOnly);
    let start = Instant::now();
    reports.set(&task, None, complete);
    assert!(reports.request_reader(&task, start));
    assert!(!reports.request_reader(&task, start + Duration::from_secs(1)));
    reports.set(&task, Some(TaskBlocker::Capacity), None);
    assert_eq!(reports.get(&task), (Some(TaskBlocker::Capacity), complete));
    assert!(reports.reader_pending(&task, start + Duration::from_secs(29)));
    assert!(!reports.reader_pending(&task, start + Duration::from_secs(30)));
    assert!(reports.request_reader(&task, start + Duration::from_secs(31)));
    reports.reader_opened(task_id, task.control_version());
    assert!(!reports.reader_pending(&task, start + Duration::from_secs(32)));
}

#[test]
fn newer_intent_cancels_pending_playback_and_release_forgets_the_report() {
    let reports = Reports::default();
    let task = ready();
    let task_id = task.execution().task;
    let now = Instant::now();
    reports.set(&task, None, Some(Completion::AllVerified));
    assert!(reports.request_reader(&task, now));
    let (removed, _) = task
        .remove(task_id, task.control_version())
        .expect("remove");
    // The next client can arrive before the coordinator publishes a new report.
    assert!(!reports.reader_pending(&removed, now));
    reports.set(&removed, Some(TaskBlocker::Files), None);
    assert!(!reports.reader_pending(&removed, now));
    assert!(!reports.request_reader(&task, now));
    assert_eq!(reports.get(&removed), (Some(TaskBlocker::Files), None));
    reports.forget(task_id);
    assert!(reports.0.lock().expect("reports").is_empty());
}
