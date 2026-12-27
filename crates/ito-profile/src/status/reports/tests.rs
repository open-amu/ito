//! A completed task can wait for a reader without a live session. Losing
//! its control version or releasing the claim must discard that demand.

use super::*;
use ito_domain::{Download, ExecutionId, InstanceEpoch, InstanceId, OutputId, Session, SourceId};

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
